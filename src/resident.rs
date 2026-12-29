//! The part that is always running. It keeps the few things the tray menu shows
//! and leaves every operation and window to `rondine-ui`, which it starts on demand.

use std::{process::Stdio, time::Duration};

use anyhow::{Context as _, Result};
use futures::{StreamExt as _, channel::mpsc as feed_mpsc};
use tokio::{
    io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader},
    net::UnixStream,
    sync::mpsc::{self, UnboundedReceiver, UnboundedSender},
    time::{Instant, sleep, timeout_at},
};
use tonic::transport::Channel;

use crate::{
    daemon::{self, Feed},
    desktop,
    i18n::{self, t, tf},
    ipc::{self, Command, Report},
    model::{
        self, Action, ActiveProfile, Features, Profile, Status, remaining_label, unique_profiles,
        unix_now,
    },
    notify::{Answer, Button, Notifier},
    prefs::{self, Prefs},
    proto, single_instance,
    tray::{self, ExitNode, Model},
};

const QUIT_TIMEOUT: Duration = Duration::from_secs(5);
/// Keeps the remaining session time in the menu current.
const SESSION_REFRESH: Duration = Duration::from_secs(30);
/// When what starting up needed has been freed.
const SETTLED_AFTER: Duration = Duration::from_secs(3);

/// The fields of `StatusResponse` the tray needs. Prost skips the others, above
/// all the list of peers, without allocating anything for them.
#[derive(Clone, PartialEq, prost::Message)]
pub struct TrayStatus {
    #[prost(string, tag = "1")]
    pub status: String,
    #[prost(message, optional, tag = "2")]
    pub full_status: Option<TrayFullStatus>,
    #[prost(string, tag = "3")]
    pub daemon_version: String,
    #[prost(message, optional, tag = "4")]
    pub session_expires_at: Option<prost_types::Timestamp>,
    #[prost(bool, optional, tag = "5")]
    pub client_routes_disabled: Option<bool>,
}

#[derive(Clone, PartialEq, prost::Message)]
pub struct TrayFullStatus {
    #[prost(uint64, tag = "11")]
    pub networks_revision: u64,
}

#[derive(Debug)]
pub enum Message {
    Feed(Feed<TrayStatus>),
    Profiles(Vec<Profile>, ActiveProfile),
    Features(Features),
    ExitNodes(Vec<ExitNode>),
    Command(Command),
    Answer(Answer),
    /// From the window process with this number.
    Report(u32, Report),
    WindowsGone(u32),
    NoTray,
}

struct Windows {
    number: u32,
    commands: UnboundedSender<Command>,
    sent: u64,
}

pub struct Resident {
    pub(crate) status: Status,
    pub(crate) daemon_version: String,
    pub(crate) client_routes_disabled: bool,
    session_expires: i64,
    networks_revision: Option<u64>,
    pub(crate) exit_nodes: Vec<ExitNode>,
    pub(crate) profiles: Vec<Profile>,
    pub(crate) active: ActiveProfile,
    pub(crate) features: Features,
    pub(crate) prefs: Prefs,
    pub(crate) action: Action,
    pub(crate) cancellable: bool,
    username: String,
    daemon_addr: String,
    channel: Channel,
    notifier: Notifier,
    messages: UnboundedSender<Message>,
    windows: Option<Windows>,
    windows_started: u32,
    without_tray: bool,
    /// Set while waiting for the window process to save its changes.
    quit_by: Option<Instant>,
    /// Whether quitting has a connection to end.
    end_connection: bool,
}

/// One heap instead of one per thread, giving large buffers back at once.
pub fn tune_allocator() {
    #[cfg(target_env = "gnu")]
    // SAFETY: called before any other thread exists; only sets parameters.
    unsafe {
        nix::libc::mallopt(nix::libc::M_ARENA_MAX, 1);
        nix::libc::mallopt(nix::libc::M_MMAP_THRESHOLD, 64 * 1024);
        nix::libc::mallopt(nix::libc::M_TRIM_THRESHOLD, 64 * 1024);
    }
}

fn return_free_memory() {
    #[cfg(target_env = "gnu")]
    // SAFETY: may be called at any time and from any thread.
    unsafe {
        nix::libc::malloc_trim(0);
    }
}

pub async fn run(
    daemon_addr: String,
    minimized: bool,
    launches: Option<std::os::unix::net::UnixListener>,
) -> Result<()> {
    let (messages, mut inbox) = mpsc::unbounded_channel();
    let channel = daemon::channel(&daemon_addr)?;
    let prefs = Prefs::load();
    i18n::apply(prefs.language.as_deref());

    let mut resident = Resident {
        status: Status::Unknown,
        daemon_version: String::new(),
        client_routes_disabled: false,
        session_expires: 0,
        networks_revision: None,
        exit_nodes: Vec::new(),
        profiles: Vec::new(),
        active: ActiveProfile::Unknown,
        features: Features::empty(),
        prefs,
        action: Action::None,
        cancellable: false,
        username: model::username(),
        daemon_addr,
        channel: channel.clone(),
        notifier: Notifier::new(messages.clone()),
        messages: messages.clone(),
        windows: None,
        windows_started: 0,
        without_tray: false,
        quit_by: None,
        end_connection: false,
    };
    // Before any window, which would otherwise appear without its icon.
    desktop::register();
    if !minimized {
        resident.forward(Command::Open);
    }

    if let Some(listener) = launches {
        let messages = messages.clone();
        tokio::spawn(async move {
            let on_launch = || {
                let _ = messages.send(Message::Command(Command::Open));
            };
            if let Err(err) = single_instance::watch(listener, on_launch).await {
                log::warn!("single-instance socket: {err}");
            }
        });
    }
    let (feed, mut feeds) = feed_mpsc::unbounded();
    tokio::spawn(daemon::status_loop(channel.clone(), feed.clone()));
    tokio::spawn(daemon::event_loop(daemon::client(channel.clone()), feed));
    let feed_messages = messages.clone();
    tokio::spawn(async move {
        while let Some(feed) = feeds.next().await {
            if feed_messages.send(Message::Feed(feed)).is_err() {
                return;
            }
        }
    });
    tokio::spawn(async {
        sleep(SETTLED_AFTER).await;
        return_free_memory();
    });

    let mut shown = Model::new(&resident);
    let tray = tray::spawn(shown.clone(), messages.clone())
        .await
        .inspect_err(|err| {
            log::error!("tray icon unavailable: {err}");
            let _ = messages.send(Message::NoTray);
        })
        .ok();

    while resident.step(&mut inbox).await {
        let model = Model::new(&resident);
        if model != shown {
            shown = model.clone();
            if let Some(tray) = &tray {
                tray.update(|tray| tray.set_model(model)).await;
            }
        }
    }

    if resident.end_connection {
        let mut client = daemon::client(channel);
        let down = client.down(proto::DownRequest {});
        match tokio::time::timeout(QUIT_TIMEOUT, down).await {
            Ok(Err(err)) => log::warn!("disconnect on quit: {}", err.message()),
            Err(_) => log::warn!("disconnect on quit: timed out"),
            Ok(Ok(_)) => {}
        }
    }
    if let Some(tray) = tray {
        tray.shutdown().await;
    }
    Ok(())
}

impl Resident {
    /// Handles one message. Returns whether to go on.
    async fn step(&mut self, inbox: &mut UnboundedReceiver<Message>) -> bool {
        let wake = match self.quit_by {
            Some(deadline) => Some(deadline),
            None => self
                .session_remaining()
                .map(|_| Instant::now() + SESSION_REFRESH),
        };
        let message = match wake {
            Some(at) => match timeout_at(at, inbox.recv()).await {
                Ok(message) => message,
                Err(_) => return self.quit_by.is_none(),
            },
            None => inbox.recv().await,
        };
        message.is_some_and(|message| self.handle(message))
    }

    fn handle(&mut self, message: Message) -> bool {
        match message {
            Message::Feed(Feed::Status(status)) => self.on_status(*status),
            Message::Feed(Feed::Event(event)) => self.on_event(event),
            Message::Feed(Feed::Unreachable) => self.on_offline(Status::Unavailable),
            Message::Feed(Feed::AccessDenied) => self.on_offline(Status::AccessDenied),
            Message::Feed(Feed::Outdated) => self.on_offline(Status::Outdated),
            Message::Profiles(profiles, active) => {
                self.profiles = profiles;
                self.active = active;
            }
            Message::Features(features) => self.features = features,
            Message::ExitNodes(nodes) => {
                if self.status == Status::Connected {
                    self.exit_nodes = nodes;
                }
            }
            Message::Command(Command::Quit) => return self.quit(),
            Message::Command(command) => self.forward(command),
            Message::Answer(Answer::Open) => self.forward(Command::Open),
            Message::Answer(Answer::Extend) => self.forward(Command::ExtendSession),
            Message::Answer(Answer::Dismiss) => self.dismiss_session_warning(),
            Message::NoTray => {
                log::warn!("no tray icon: closing the last window will quit");
                self.without_tray = true;
                // Nothing else could show that we are running.
                if self.windows.is_none() {
                    self.forward(Command::Open);
                }
            }
            Message::Report(number, report) if self.is_current(number) => {
                return self.on_report(report);
            }
            Message::WindowsGone(number) if self.is_current(number) => {
                self.windows = None;
                self.action = Action::None;
                if self.quit_by.is_some() {
                    return false;
                }
                if self.without_tray {
                    return self.quit();
                }
            }
            Message::Report(..) | Message::WindowsGone(_) => {}
        }
        true
    }

    fn on_status(&mut self, snapshot: TrayStatus) {
        let previous = std::mem::replace(&mut self.status, Status::parse(&snapshot.status));
        let revision = snapshot
            .full_status
            .map_or(0, |full| full.networks_revision);
        self.daemon_version = snapshot.daemon_version;
        self.client_routes_disabled = snapshot.client_routes_disabled.unwrap_or(false);
        self.session_expires = snapshot.session_expires_at.map_or(0, |at| at.seconds);
        if self.status != Status::Connected {
            self.exit_nodes = Vec::new();
            self.networks_revision = None;
        } else if self.networks_revision != Some(revision) {
            self.networks_revision = Some(revision);
            self.load_exit_nodes();
        }
        if previous == self.status {
            return;
        }
        self.load_profiles();
        if previous == Status::Unknown || previous.offline() {
            self.load_features();
        }
        if self.status == Status::SessionExpired && self.action == Action::None {
            self.notify(
                "notify.sessionExpired.title",
                t("notify.sessionExpired.body").to_string(),
                vec![],
            );
        }
    }

    fn on_offline(&mut self, status: Status) {
        self.status = status;
        self.daemon_version = String::new();
        self.session_expires = 0;
        self.exit_nodes = Vec::new();
        self.networks_revision = None;
    }

    fn on_event(&mut self, event: proto::SystemEvent) {
        use proto::system_event::{Category, Severity};
        if event.category() == Category::Approval {
            return self.forward(Command::Approval(event.metadata));
        }
        let meta = |key: &str| event.metadata.get(key).map(String::as_str).unwrap_or("");
        match meta("kind") {
            "profile-list-changed" => return self.load_profiles(),
            "log-level-changed" => return,
            _ => {}
        }
        match meta("type") {
            "config_changed" => {
                self.load_features();
                if meta("source") == "mdm" {
                    self.notify(
                        "notify.mdm.policyApplied.title",
                        t("notify.mdm.policyApplied.body").to_string(),
                        vec![],
                    );
                }
                return;
            }
            "policy_applied" => return,
            _ => {}
        }
        let has = |key: &str| event.metadata.contains_key(key);
        if has("new_version_available") || has("progress_window") || meta("network") == "::/0" {
            return;
        }
        if has("session_deadline_rejected") {
            return self.notify(
                "notify.sessionDeadlineRejected.title",
                t("notify.sessionDeadlineRejected.body").to_string(),
                vec![],
            );
        }
        if has("session_warning") || has("session_final_warning") {
            let body = match self.session_remaining() {
                Some(seconds) => tf(
                    "notify.sessionWarning.body",
                    &[("remaining", &remaining_label(seconds))],
                ),
                None => t("notify.sessionWarning.bodyGeneric"),
            };
            let button = |key, answer| (t(key).to_string(), answer);
            return self.notify(
                "notify.sessionWarning.title",
                body.to_string(),
                vec![
                    button("notify.sessionWarning.extend", Answer::Extend),
                    button("notify.sessionWarning.dismiss", Answer::Dismiss),
                ],
            );
        }
        if event.user_message.is_empty() {
            return;
        }
        let title = format!("{:?}: {:?}", event.severity(), event.category());
        let critical = event.severity() == Severity::Critical;
        let (mut client, notifier) = (self.client(), self.notifier.clone());
        let request = proto::GetConfigRequest {
            profile_name: self.active.id().unwrap_or_default().to_string(),
            username: self.username.clone(),
        };
        tokio::spawn(async move {
            // Asked for each time: events are rare, and it is always current.
            let muted = !critical
                && !request.profile_name.is_empty()
                && client
                    .get_config(request)
                    .await
                    .is_ok_and(|config| config.get_ref().disable_notifications);
            if !muted {
                notifier.show(title, event.user_message, vec![]);
            }
        });
    }

    fn on_report(&mut self, report: Report) -> bool {
        match report {
            Report::Action {
                action,
                cancellable,
            } => {
                self.action = action;
                self.cancellable = cancellable;
            }
            Report::Notify { title, body } => self.notifier.show(title, body, vec![]),
            Report::PreferencesChanged => {
                self.prefs = Prefs::load();
                i18n::apply(self.prefs.language.as_deref());
            }
            Report::Idle(received) => {
                if self.windows.as_ref().is_some_and(|w| w.sent == received) {
                    if self.without_tray {
                        return self.quit();
                    }
                    // Closes the socket. The next command starts another process,
                    // even if this one takes a moment to end.
                    self.windows = None;
                    self.action = Action::None;
                }
            }
            Report::Quit => {
                self.end_connection |= self.has_connection();
                return false;
            }
        }
        true
    }

    fn notify(&self, title: &str, body: String, buttons: Vec<Button>) {
        self.notifier.show(t(title).to_string(), body, buttons);
    }

    pub(crate) fn session_remaining(&self) -> Option<i64> {
        (self.session_expires > 0 && self.connected()).then(|| self.session_expires - unix_now())
    }

    pub(crate) fn connected(&self) -> bool {
        self.status == Status::Connected && matches!(self.action, Action::None | Action::Connecting)
    }

    // ---- Daemon -----------------------------------------------------------

    fn client(&self) -> daemon::Client {
        daemon::client(self.channel.clone())
    }

    fn load_profiles(&self) {
        let (mut client, messages) = (self.client(), self.messages.clone());
        let username = self.username.clone();
        tokio::spawn(async move {
            let loaded = async {
                let list = client
                    .list_profiles(proto::ListProfilesRequest { username })
                    .await?
                    .into_inner();
                let active = client
                    .get_active_profile(proto::GetActiveProfileRequest {})
                    .await?
                    .into_inner();
                Ok::<_, tonic::Status>((list, active))
            };
            match loaded.await {
                Ok((list, active)) => {
                    let profiles = unique_profiles(&list.profiles);
                    let active = ActiveProfile::find(&profiles, &active.id);
                    let _ = messages.send(Message::Profiles(profiles, active));
                }
                Err(err) => log::warn!("load profiles: {}", err.message()),
            }
        });
    }

    fn load_features(&self) {
        let (mut client, messages) = (self.client(), self.messages.clone());
        tokio::spawn(async move {
            match client.get_features(proto::GetFeaturesRequest {}).await {
                Ok(features) => {
                    let _ = messages.send(Message::Features(features.get_ref().into()));
                }
                Err(err) => log::warn!("get features: {}", err.message()),
            }
        });
    }

    fn load_exit_nodes(&self) {
        let (mut client, messages) = (self.client(), self.messages.clone());
        tokio::spawn(async move {
            match client.list_networks(proto::ListNetworksRequest {}).await {
                Ok(networks) => {
                    let mut nodes: Vec<ExitNode> = networks
                        .into_inner()
                        .routes
                        .into_iter()
                        .filter(model::is_exit_node)
                        .map(|network| ExitNode {
                            id: network.id,
                            selected: network.selected,
                        })
                        .collect();
                    nodes.sort_by_cached_key(|node| node.id.to_lowercase());
                    let _ = messages.send(Message::ExitNodes(nodes));
                }
                Err(err) => log::debug!("list networks: {}", err.message()),
            }
        });
    }

    fn dismiss_session_warning(&self) {
        let mut client = self.client();
        tokio::spawn(async move {
            let request = proto::DismissSessionWarningRequest {};
            if let Err(err) = client.dismiss_session_warning(request).await {
                log::warn!("dismiss session warning: {}", err.message());
            }
        });
    }

    // ---- Window process ---------------------------------------------------

    fn is_current(&self, number: u32) -> bool {
        self.windows.as_ref().is_some_and(|w| w.number == number)
    }

    /// Passes a command to the window process, starting it if necessary.
    fn forward(&mut self, command: Command) {
        if self.quit_by.is_some() {
            return;
        }
        if self.windows.is_none() {
            match self.start_windows() {
                Ok(windows) => self.windows = Some(windows),
                Err(err) => {
                    log::error!("start the window process: {err:#}");
                    self.notifier
                        .show("Rondine".into(), format!("{err:#}"), vec![]);
                    return;
                }
            }
        }
        if let Some(windows) = &mut self.windows {
            windows.sent += 1;
            let _ = windows.commands.send(command);
        }
    }

    fn start_windows(&mut self) -> Result<Windows> {
        let (ours, theirs) = std::os::unix::net::UnixStream::pair()?;
        ours.set_nonblocking(true)?;
        let program = prefs::beside(&std::env::current_exe()?, "rondine-ui")?;
        let mut child = tokio::process::Command::new(&program)
            .args(["--daemon-addr", &self.daemon_addr])
            .stdin(Stdio::from(std::os::fd::OwnedFd::from(theirs)))
            .spawn()
            .with_context(|| program.display().to_string())?;
        self.windows_started += 1;
        let number = self.windows_started;
        let (reader, mut writer) = UnixStream::from_std(ours)?.into_split();
        let (commands, mut outbox) = mpsc::unbounded_channel::<Command>();
        tokio::spawn(async move {
            while let Some(command) = outbox.recv().await {
                if writer.write_all(&ipc::encode(&command)).await.is_err() {
                    return;
                }
            }
            // Dropping the writer tells the window process to end.
        });
        let messages = self.messages.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::with_capacity(512, reader).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if let Some(report) = ipc::decode(&line) {
                    let _ = messages.send(Message::Report(number, report));
                }
            }
            match child.wait().await {
                Ok(status) if !status.success() => log::warn!("window process: {status}"),
                Err(err) => log::warn!("window process: {err}"),
                Ok(_) => {}
            }
            let _ = messages.send(Message::WindowsGone(number));
            return_free_memory();
        });
        Ok(Windows {
            number,
            commands,
            sent: 0,
        })
    }

    // ---- Quitting ---------------------------------------------------------

    fn has_connection(&self) -> bool {
        let running = matches!(self.status, Status::Connected | Status::Connecting)
            || self.action != Action::None;
        // Another user's connection is not ours to end.
        running && self.active != ActiveProfile::Foreign && !self.prefs.keep_connected_on_quit
    }

    /// Lets the window process save its changes first, if there is one. Returns
    /// whether that has to be waited for.
    fn quit(&mut self) -> bool {
        self.end_connection |= self.has_connection();
        let Some(windows) = &self.windows else {
            return false;
        };
        if self.quit_by.is_none() {
            let _ = windows.commands.send(Command::Quit);
            self.quit_by = Some(Instant::now() + QUIT_TIMEOUT);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use prost::Message as _;

    use super::*;

    #[test]
    fn reads_its_part_of_the_status() {
        let full = proto::StatusResponse {
            status: "Connected".into(),
            daemon_version: "1".into(),
            session_expires_at: Some(prost_types::Timestamp {
                seconds: 7,
                nanos: 0,
            }),
            client_routes_disabled: Some(true),
            full_status: Some(proto::FullStatus {
                networks_revision: 9,
                peers: vec![proto::PeerState {
                    ip: "x".into(),
                    ..Default::default()
                }],
                ..Default::default()
            }),
            ..Default::default()
        };
        let status = TrayStatus::decode(full.encode_to_vec().as_slice()).unwrap();
        assert_eq!(status.status, "Connected");
        assert_eq!(status.daemon_version, "1");
        assert_eq!(status.session_expires_at.unwrap().seconds, 7);
        assert_eq!(status.client_routes_disabled, Some(true));
        assert_eq!(status.full_status.unwrap().networks_revision, 9);
    }
}
