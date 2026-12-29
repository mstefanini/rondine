//! Everything the windows and the tray display, and every operation they offer.

use std::{
    collections::HashMap,
    rc::Rc,
    time::{Duration, Instant},
};

use futures::StreamExt;
use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, AsyncApp, Context, Entity, EventEmitter, SharedString,
    Task, WeakEntity,
};

use crate::{
    daemon::{Call, Client, Daemon, DaemonError, Feed, Reason},
    i18n::{self, t, tf},
    ipc::{Link, Report},
    model::{
        self, Action, ActiveProfile, Features, Flag, Profile, Settings, Status, Toggle, unix_now,
    },
    prefs::{self, Prefs},
    proto,
};

/// A transition can be abandoned once it has taken this long.
const FORCE_CANCEL_AFTER: Duration = Duration::from_secs(7);
/// How long to show "Connecting" without the daemon confirming it.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
const PENDING_NETWORK_TTL: Duration = Duration::from_secs(4);
const SAVE_DEBOUNCE: Duration = Duration::from_millis(400);
/// Less than the tray process waits for.
const QUIT_SAVE_TIMEOUT: Duration = Duration::from_secs(4);
/// Accept buttons stay inert this long, so that a click already under way
/// cannot approve a remote session.
pub const APPROVAL_ARMING: Duration = Duration::from_millis(800);
const APPROVAL_FALLBACK_SECONDS: i64 = 13;

pub type ModalAction = Rc<dyn Fn(&mut AppState, &mut Context<AppState>)>;

#[derive(Clone)]
pub enum Modal {
    Error {
        title: SharedString,
        message: SharedString,
        command: Option<SharedString>,
    },
    /// Waiting for a sign-in in the browser.
    Login { url: SharedString },
    Confirm {
        title: SharedString,
        message: SharedString,
        confirm: SharedString,
        danger: bool,
        action: ModalAction,
    },
}

#[derive(Debug, Clone)]
pub struct Approval {
    pub request_id: String,
    pub kind: String,
    pub initiator: String,
    pub peer_name: String,
    pub source_ip: String,
    pub username: String,
    pub peer_key: String,
    pub deadline: i64,
    pub shown_at: Instant,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    General,
    Network,
    Security,
    Profiles,
    RemoteAccess,
    Advanced,
    About,
}

pub enum AppEvent {
    ShowMain,
    ShowSettings(Tab),
}

pub struct AppState {
    daemon: Daemon,
    /// To the tray process, which shows notifications and ends the program.
    link: Link,
    pub username: String,
    pub prefs: Prefs,
    pub status: Status,
    pub snapshot: proto::StatusResponse,
    networks: Vec<proto::Network>,
    networks_revision: Option<u64>,
    networks_loaded: bool,
    pending_networks: HashMap<String, (bool, Instant)>,
    pub profiles: Vec<Profile>,
    pub active: ActiveProfile,
    pub config: Option<proto::GetConfigResponse>,
    pub features: Features,
    /// The settings an administrator has fixed.
    managed: Settings,
    pending_config: Option<proto::SetConfigRequest>,
    save_task: Option<Task<()>>,
    pub action: Action,
    action_since: Instant,
    action_generation: u64,
    action_task: Option<Task<()>>,
    /// Whether to start a sign-in if the daemon asks for one while connecting.
    login_on_demand: bool,
    seen_connecting: bool,
    extend_task: Option<Task<()>>,
    modal: Option<Modal>,
    modal_in_settings: bool,
    pub approval: Option<Approval>,
    pub main_window: Option<AnyWindowHandle>,
    pub settings_window: Option<AnyWindowHandle>,
    quitting: bool,
}

impl EventEmitter<AppEvent> for AppState {}

async fn up(mut client: Client, profile: String, username: String) -> Result<(), tonic::Status> {
    client
        .up(proto::UpRequest {
            profile_name: Some(profile).filter(|p| !p.is_empty()),
            username: Some(username),
            r#async: true,
        })
        .await
        .map(|_| ())
}

async fn down(mut client: Client) -> Result<(), tonic::Status> {
    client.down(proto::DownRequest {}).await.map(|_| ())
}

#[derive(Debug, PartialEq, Eq)]
enum ConnectStep {
    Wait,
    /// The daemon has started connecting.
    Progress,
    Login,
    Finish,
}

/// What a status received during [`Action::Connecting`] means for it.
fn connect_step(status: Status, login_on_demand: bool, seen_connecting: bool) -> ConnectStep {
    match status {
        Status::Connected => ConnectStep::Finish,
        Status::Connecting => ConnectStep::Progress,
        _ if status.needs_login() && login_on_demand => ConnectStep::Login,
        _ if (status == Status::Idle || status.needs_login()) && seen_connecting => {
            ConnectStep::Finish
        }
        _ => ConnectStep::Wait,
    }
}

fn is_web_url(url: &str) -> bool {
    url.starts_with("https://") || url.starts_with("http://")
}

impl AppState {
    pub fn new(daemon: Daemon, link: Link, prefs: Prefs, cx: &mut App) -> Entity<Self> {
        let username = model::username();
        cx.new(|cx: &mut Context<Self>| {
            let mut feed = daemon.subscribe();
            cx.spawn(async move |this, cx| {
                while let Some(message) = feed.next().await {
                    if this
                        .update(cx, |this, cx| this.on_feed(message, cx))
                        .is_err()
                    {
                        break;
                    }
                }
            })
            .detach();
            // Keeps relative times and the session countdown current.
            cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor()
                        .timer(Duration::from_secs(30))
                        .await;
                    if this.update(cx, |_, cx| cx.notify()).is_err() {
                        break;
                    }
                }
            })
            .detach();
            Self {
                daemon,
                link,
                username,
                prefs,
                status: Status::Unknown,
                snapshot: Default::default(),
                networks: Vec::new(),
                networks_revision: None,
                networks_loaded: false,
                pending_networks: HashMap::new(),
                profiles: Vec::new(),
                active: ActiveProfile::Unknown,
                config: None,
                features: Features::empty(),
                managed: Settings::empty(),
                pending_config: None,
                save_task: None,
                action: Action::None,
                action_since: Instant::now(),
                action_generation: 0,
                action_task: None,
                login_on_demand: false,
                seen_connecting: false,
                extend_task: None,
                modal: None,
                modal_in_settings: false,
                approval: None,
                main_window: None,
                settings_window: None,
                quitting: false,
            }
        })
    }

    // ---- Derived state ----------------------------------------------------

    pub fn toggle_state(&self) -> Toggle {
        Toggle::new(self.status, self.action, self.cancellable())
    }

    pub fn cancellable(&self) -> bool {
        self.action_since.elapsed() >= FORCE_CANCEL_AFTER
    }

    pub fn connected(&self) -> bool {
        self.status == Status::Connected && matches!(self.action, Action::None | Action::Connecting)
    }

    pub fn peers(&self) -> &[proto::PeerState] {
        self.snapshot
            .full_status
            .as_ref()
            .map_or(&[], |full| &full.peers)
    }

    pub fn local_peer(&self) -> Option<&proto::LocalPeerState> {
        self.snapshot
            .full_status
            .as_ref()?
            .local_peer_state
            .as_ref()
    }

    /// Networks with not yet confirmed selections applied.
    pub fn networks(&self) -> Vec<proto::Network> {
        let mut networks = self.networks.clone();
        for network in &mut networks {
            if let Some((selected, since)) = self.pending_networks.get(&network.id)
                && since.elapsed() < PENDING_NETWORK_TTL
            {
                network.selected = *selected;
            }
        }
        networks
    }

    pub fn exit_nodes(&self) -> Vec<proto::Network> {
        let mut nodes = self.networks();
        nodes.retain(model::is_exit_node);
        nodes.sort_by_cached_key(|n| n.id.to_lowercase());
        nodes
    }

    /// Whether the running connection ignores routes from other peers.
    pub fn client_routes_disabled(&self) -> bool {
        self.snapshot.client_routes_disabled.unwrap_or_else(|| {
            self.config
                .as_ref()
                .is_some_and(|c| c.disable_client_routes)
        })
    }

    pub fn managed(&self, settings: impl Into<Settings>) -> bool {
        self.managed.contains(settings.into())
    }

    /// The setting was changed since the connection was made.
    pub fn pending_reconnect(&self, flag: Flag) -> bool {
        let (Some(config), Some(running)) = (&self.config, &self.snapshot.running_config) else {
            return false;
        };
        self.connected() && Settings::awaiting_reconnect(config, running).contains(flag.into())
    }

    /// Enough is known to carry out a command.
    pub fn ready(&self) -> bool {
        self.status.offline()
            || (self.status != Status::Unknown
                && self.active != ActiveProfile::Unknown
                && (self.status != Status::Connected || self.networks_loaded))
    }

    /// Nothing would be lost by ending this process.
    pub fn idle(&self) -> bool {
        !self.quitting
            && self.action == Action::None
            && self.pending_config.is_none()
            && self.extend_task.is_none()
            && self.modal.is_none()
            && self.approval.is_none()
    }

    pub fn active_profile(&self) -> Option<&Profile> {
        match &self.active {
            ActiveProfile::Own(profile) => Some(profile),
            _ => None,
        }
    }

    fn active_id(&self) -> String {
        self.active_profile()
            .map(|p| p.id.clone())
            .unwrap_or_default()
    }

    pub fn session_remaining(&self) -> Option<i64> {
        let expires = self.snapshot.session_expires_at.as_ref()?.seconds;
        (expires > 0 && self.connected()).then(|| expires - unix_now())
    }

    pub fn advanced_view(&self) -> bool {
        self.prefs.advanced_view && !self.features.contains(Features::NO_ADVANCED_VIEW)
    }

    pub fn tab_visible(&self, tab: Tab) -> bool {
        match tab {
            Tab::Network | Tab::Security | Tab::Advanced => {
                !self.features.contains(Features::NO_SETTINGS)
            }
            Tab::Profiles => !self.features.contains(Features::NO_PROFILES),
            _ => true,
        }
    }

    // ---- Daemon feed ------------------------------------------------------

    fn on_feed(&mut self, message: Feed, cx: &mut Context<Self>) {
        match message {
            Feed::Status(snapshot) => self.on_status(*snapshot, cx),
            Feed::Event(event) => self.on_event(event, cx),
            Feed::Unreachable => self.on_offline(Status::Unavailable),
            Feed::AccessDenied => self.on_offline(Status::AccessDenied),
            Feed::Outdated => self.on_offline(Status::Outdated),
        }
        cx.notify();
    }

    fn on_offline(&mut self, status: Status) {
        self.status = status;
        self.snapshot = Default::default();
        self.networks.clear();
        self.networks_revision = None;
        self.networks_loaded = false;
        self.finish_action();
        if matches!(self.modal, Some(Modal::Login { .. })) {
            self.modal = None;
        }
    }

    fn on_status(&mut self, snapshot: proto::StatusResponse, cx: &mut Context<Self>) {
        let previous = std::mem::replace(&mut self.status, Status::parse(&snapshot.status));
        let status = self.status;
        let revision = snapshot
            .full_status
            .as_ref()
            .map_or(0, |full| full.networks_revision);
        self.snapshot = snapshot;

        if self.action == Action::Connecting {
            match connect_step(status, self.login_on_demand, self.seen_connecting) {
                ConnectStep::Finish => self.finish_action(),
                ConnectStep::Progress => self.seen_connecting = true,
                ConnectStep::Login => self.login(cx),
                ConnectStep::Wait => {}
            }
        }

        if status == Status::Connected {
            if previous != status || self.networks_revision != Some(revision) {
                self.networks_revision = Some(revision);
                self.load_networks(cx);
            }
        } else {
            self.networks.clear();
            self.networks_revision = None;
            self.networks_loaded = false;
        }

        if previous != status {
            self.load_profiles(cx);
            if previous == Status::Unknown || previous.offline() {
                self.load_features(cx);
            }
        }
    }

    /// The tray process handles the events that notify somebody.
    fn on_event(&mut self, event: proto::SystemEvent, cx: &mut Context<Self>) {
        let is = |key: &str, value: &str| event.metadata.get(key).is_some_and(|v| v == value);
        if is("kind", "profile-list-changed") {
            self.load_profiles(cx);
        } else if is("type", "config_changed") {
            self.load_config(cx);
            self.load_features(cx);
        }
    }

    /// Asks about a remote session, given the metadata of the daemon's event.
    pub fn on_approval(&mut self, event: &HashMap<String, String>, cx: &mut Context<Self>) {
        let meta = |key: &str| event.get(key).cloned().unwrap_or_default();
        let request_id = meta("request_id");
        if request_id.is_empty() {
            log::warn!("approval event without request_id");
            return;
        }
        let deadline = meta("expires_at")
            .parse::<prost_types::Timestamp>()
            .map_or_else(|_| unix_now() + APPROVAL_FALLBACK_SECONDS, |t| t.seconds);
        self.approval = Some(Approval {
            request_id: request_id.clone(),
            kind: meta("kind"),
            initiator: meta("initiator"),
            peer_name: meta("peer_name"),
            source_ip: meta("source_ip"),
            username: meta("username"),
            peer_key: meta("peer_pubkey"),
            deadline,
            shown_at: Instant::now(),
        });
        cx.emit(AppEvent::ShowMain);
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(APPROVAL_ARMING).await;
            // Redraws the countdown; the daemon denies by itself at the deadline.
            while let Ok(true) = this.update(cx, |this, cx| {
                let current = this
                    .approval
                    .as_ref()
                    .is_some_and(|a| a.request_id == request_id);
                if current && unix_now() >= deadline {
                    this.approval = None;
                }
                cx.notify();
                current && this.approval.is_some()
            }) {
                cx.background_executor()
                    .timer(Duration::from_millis(500))
                    .await;
            }
        })
        .detach();
    }

    pub fn respond_approval(&mut self, accept: bool, view_only: bool, cx: &mut Context<Self>) {
        let Some(approval) = &self.approval else {
            return;
        };
        if accept && approval.shown_at.elapsed() < APPROVAL_ARMING {
            return;
        }
        let request = proto::RespondApprovalRequest {
            request_id: approval.request_id.clone(),
            accept,
            view_only,
        };
        self.approval = None;
        cx.notify();
        self.background_rpc(
            "respond to approval",
            |mut c| async move { c.respond_approval(request).await },
            cx,
        );
    }

    // ---- Loading ----------------------------------------------------------

    /// Fire and forget; failures are only logged.
    fn background_rpc<T, F, Fut>(&self, what: &'static str, f: F, cx: &mut Context<Self>)
    where
        T: Send + 'static,
        F: FnOnce(Client) -> Fut,
        Fut: Future<Output = Result<T, tonic::Status>> + Send + 'static,
    {
        let call = self.daemon.call(f);
        cx.spawn(async move |_, _| {
            if let Err(err) = call.await {
                log::warn!("{what}: {err}");
            }
        })
        .detach();
    }

    fn load_networks(&mut self, cx: &mut Context<Self>) {
        let call = self
            .daemon
            .call(|mut c| async move { c.list_networks(proto::ListNetworksRequest {}).await });
        cx.spawn(async move |this, cx| match call.await {
            Ok(response) => {
                let _ = this.update(cx, |this, cx| {
                    if this.status == Status::Connected {
                        this.networks_loaded = true;
                        this.networks = response.into_inner().routes;
                        let networks = &this.networks;
                        this.pending_networks.retain(|id, (selected, _)| {
                            networks
                                .iter()
                                .any(|n| n.id == *id && n.selected != *selected)
                        });
                        cx.notify();
                    }
                });
            }
            Err(err) => log::debug!("list networks: {err}"),
        })
        .detach();
    }

    pub fn load_profiles(&mut self, cx: &mut Context<Self>) {
        let username = self.username.clone();
        let call = self.daemon.call(|mut c| async move {
            let list = c
                .list_profiles(proto::ListProfilesRequest { username })
                .await?
                .into_inner();
            let active = c
                .get_active_profile(proto::GetActiveProfileRequest {})
                .await?
                .into_inner();
            Ok((list, active))
        });
        cx.spawn(async move |this, cx| {
            let (list, active) = match call.await {
                Ok(result) => result,
                Err(err) => return log::warn!("load profiles: {err}"),
            };
            let _ = this.update(cx, |this, cx| {
                let previous = this.active_id();
                this.profiles = model::unique_profiles(&list.profiles);
                this.active = ActiveProfile::find(&this.profiles, &active.id);
                if this.config.is_none() || previous != this.active_id() {
                    this.load_config(cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn load_features(&mut self, cx: &mut Context<Self>) {
        let call = self
            .daemon
            .call(|mut c| async move { c.get_features(proto::GetFeaturesRequest {}).await });
        cx.spawn(async move |this, cx| match call.await {
            Ok(features) => {
                let _ = this.update(cx, |this, cx| {
                    this.features = features.get_ref().into();
                    cx.notify();
                });
            }
            Err(err) => log::warn!("get features: {err}"),
        })
        .detach();
    }

    pub fn load_config(&mut self, cx: &mut Context<Self>) {
        let profile_name = self.active_id();
        if profile_name.is_empty() {
            self.config = None;
            return;
        }
        let username = self.username.clone();
        let request = proto::GetConfigRequest {
            profile_name: profile_name.clone(),
            username,
        };
        let call = self
            .daemon
            .call(|mut c| async move { c.get_config(request).await });
        cx.spawn(async move |this, cx| match call.await {
            Ok(config) => {
                let _ = this.update(cx, |this, cx| {
                    // Newer local edits win; saving them reloads again.
                    if this.pending_config.is_none() && this.active_id() == profile_name {
                        let config = config.into_inner();
                        this.managed = Settings::named(&config.m_dm_managed_fields);
                        this.config = Some(config);
                        cx.notify();
                    }
                });
            }
            Err(err) => log::warn!("get config: {err}"),
        })
        .detach();
    }

    // ---- Connection -------------------------------------------------------

    fn finish_action(&mut self) {
        self.action = Action::None;
        self.action_task = None;
        self.action_generation += 1;
        self.login_on_demand = false;
    }

    /// Runs one connection-changing operation, replacing any other.
    fn start_action<F>(
        &mut self,
        action: Action,
        error_title: &'static str,
        cx: &mut Context<Self>,
        body: F,
    ) where
        F: AsyncFnOnce(&WeakEntity<Self>, &mut AsyncApp) -> Result<(), DaemonError> + 'static,
    {
        self.action = action;
        self.action_since = Instant::now();
        self.action_generation += 1;
        self.seen_connecting = false;
        self.login_on_demand = false;
        let generation = self.action_generation;
        self.action_task = Some(cx.spawn(async move |this, cx| {
            let result = body(&this, cx).await;
            let _ = this.update(cx, |this, cx| {
                if this.action_generation != generation {
                    return;
                }
                match result {
                    Err(err) => {
                        this.finish_action();
                        if matches!(this.modal, Some(Modal::Login { .. })) {
                            this.modal = None;
                        }
                        this.show_error(t(error_title), err, cx);
                    }
                    // The status feed ends `Connecting`.
                    Ok(()) if this.action != Action::Connecting => this.finish_action(),
                    Ok(()) => {}
                }
                cx.notify();
            });
        }));
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(FORCE_CANCEL_AFTER + Duration::from_millis(50))
                .await;
            let _ = this.update(cx, |_, cx| cx.notify());
        })
        .detach();
        if action == Action::Connecting {
            self.limit_connecting(cx);
        }
        cx.notify();
    }

    /// Turns the running action into `Connecting`, which the status feed ends.
    fn enter_connecting(&mut self, login_on_demand: bool, cx: &mut Context<Self>) {
        self.action = Action::Connecting;
        self.login_on_demand = login_on_demand;
        self.limit_connecting(cx);
        cx.notify();
    }

    /// Gives up on `Connecting` if nothing has ended it in time, counted from now.
    fn limit_connecting(&self, cx: &mut Context<Self>) {
        let generation = self.action_generation;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(CONNECT_TIMEOUT).await;
            let _ = this.update(cx, |this, cx| {
                if this.action_generation == generation && this.action == Action::Connecting {
                    this.finish_action();
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub fn toggle(&mut self, cx: &mut Context<Self>) {
        let toggle = self.toggle_state();
        if !toggle.enabled {
            return;
        }
        if toggle.on || toggle.busy {
            self.disconnect(cx);
        } else {
            self.connect(cx);
        }
    }

    pub fn connect(&mut self, cx: &mut Context<Self>) {
        if self.status.needs_login() {
            return self.login(cx);
        }
        let call = self.up_call();
        self.start_action(
            Action::Connecting,
            "connect.error.connectTitle",
            cx,
            async move |_, _| call.await,
        );
        self.login_on_demand = true;
    }

    fn up_call(&self) -> Call<()> {
        let (profile, username) = (self.active_id(), self.username.clone());
        self.daemon.call(|c| up(c, profile, username))
    }

    pub fn disconnect(&mut self, cx: &mut Context<Self>) {
        if matches!(self.modal, Some(Modal::Login { .. })) {
            self.modal = None;
        }
        let call = self.daemon.call(down);
        self.start_action(
            Action::Disconnecting,
            "connect.error.disconnectTitle",
            cx,
            async move |_, _| call.await,
        );
    }

    fn login(&mut self, cx: &mut Context<Self>) {
        let username = self.username.clone();
        let daemon = self.daemon.clone();
        self.start_action(
            Action::LoggingIn,
            "connect.error.loginTitle",
            cx,
            async move |this, cx| {
                let active = daemon
                    .call(|mut c| async move {
                        c.get_active_profile(proto::GetActiveProfileRequest {})
                            .await
                    })
                    .await?
                    .into_inner();
                let request = proto::LoginRequest {
                    is_unix_desktop_client: true,
                    profile_name: Some(active.id.clone()),
                    username: Some(username.clone()),
                    hint: prefs::profile_email(&active.id),
                    ..Default::default()
                };
                let login = daemon
                    .call(|mut c| async move { c.login(request).await })
                    .await?
                    .into_inner();
                if login.needs_sso_login {
                    let url = Some(login.verification_uri_complete)
                        .filter(|url| !url.is_empty())
                        .unwrap_or(login.verification_uri);
                    let _ = this.update(cx, |this, cx| this.open_login(url, cx));
                    let user_code = login.user_code;
                    let done = daemon
                        .call(|mut c| async move {
                            c.wait_sso_login(proto::WaitSsoLoginRequest {
                                user_code,
                                ..Default::default()
                            })
                            .await
                        })
                        .await?
                        .into_inner();
                    if !done.email.is_empty()
                        && let Err(err) = prefs::set_profile_email(&active.id, &done.email)
                    {
                        log::warn!("store profile email: {err}");
                    }
                    let _ = this.update(cx, |this, cx| {
                        this.modal = None;
                        this.load_profiles(cx);
                    });
                }
                daemon.call(|c| up(c, active.id, username)).await?;
                let _ = this.update(cx, |this, cx| {
                    // The feed may already have reported what `up` led to.
                    if this.status != Status::Connected {
                        this.seen_connecting = this.status == Status::Connecting;
                        this.enter_connecting(false, cx);
                    }
                });
                Ok(())
            },
        );
    }

    fn open_login(&mut self, url: String, cx: &mut Context<Self>) {
        if is_web_url(&url) {
            cx.open_url(&url);
        } else {
            log::warn!("daemon returned an unusable sign-in address");
        }
        self.show_modal(Modal::Login { url: url.into() }, cx);
    }

    pub fn cancel_login(&mut self, cx: &mut Context<Self>) {
        self.modal = None;
        self.extend_task = None;
        if self.action == Action::LoggingIn {
            self.finish_action();
        }
        cx.notify();
    }

    /// Renews the SSO session without interrupting the connection.
    pub fn extend_session(&mut self, cx: &mut Context<Self>) {
        let daemon = self.daemon.clone();
        let request = proto::RequestExtendAuthSessionRequest {
            hint: self.active_profile().and_then(|p| p.email.clone()),
            has_graphical_session: true,
        };
        self.extend_task = Some(cx.spawn(async move |this, cx| {
            let result: Result<(), DaemonError> = async {
                let flow = daemon
                    .call(|mut c| async move { c.request_extend_auth_session(request).await })
                    .await?
                    .into_inner();
                let url = Some(flow.verification_uri_complete)
                    .filter(|url| !url.is_empty())
                    .unwrap_or(flow.verification_uri);
                let _ = this.update(cx, |this, cx| this.open_login(url, cx));
                let wait = proto::WaitExtendAuthSessionRequest {
                    device_code: flow.device_code,
                    user_code: flow.user_code,
                };
                daemon
                    .call(|mut c| async move { c.wait_extend_auth_session(wait).await })
                    .await?;
                Ok(())
            }
            .await;
            let _ = this.update(cx, |this, cx| {
                this.modal = None;
                this.extend_task = None;
                match result {
                    Ok(()) => this.notify(
                        t("notify.sessionWarning.successTitle"),
                        t("notify.sessionWarning.successBody"),
                    ),
                    Err(err) => this.show_error(t("sessionExpiration.extendFailedTitle"), err, cx),
                }
                cx.notify();
            });
        }));
    }

    // ---- Networks ---------------------------------------------------------

    fn mark_pending(&mut self, ids: &[String], selected: bool) {
        for id in ids {
            self.pending_networks
                .insert(id.clone(), (selected, Instant::now()));
        }
    }

    pub fn select_networks(&mut self, ids: Vec<String>, selected: bool, cx: &mut Context<Self>) {
        if ids.is_empty() || self.client_routes_disabled() {
            return;
        }
        self.mark_pending(&ids, selected);
        let request = proto::SelectNetworksRequest {
            network_i_ds: ids,
            append: selected,
            all: false,
        };
        let call = self.daemon.call(|mut c| async move {
            if selected {
                c.select_networks(request).await
            } else {
                c.deselect_networks(request).await
            }
        });
        self.finish_selection(t("nav.resources.title"), call, cx);
    }

    /// Uses `id` as the only exit node, or none.
    pub fn select_exit_node(&mut self, id: Option<String>, cx: &mut Context<Self>) {
        if self.client_routes_disabled() {
            return;
        }
        let others: Vec<String> = self
            .exit_nodes()
            .into_iter()
            .filter(|n| n.selected && Some(&n.id) != id.as_ref())
            .map(|n| n.id)
            .collect();
        self.mark_pending(&others, false);
        if let Some(id) = &id {
            self.mark_pending(std::slice::from_ref(id), true);
        }
        let title = tf(
            "notify.error.exitNode",
            &[(
                "name",
                id.as_deref()
                    .or(others.first().map(String::as_str))
                    .unwrap_or(""),
            )],
        );
        let call = self.daemon.call(|mut c| async move {
            let request = |ids, append| proto::SelectNetworksRequest {
                network_i_ds: ids,
                append,
                all: false,
            };
            let mut response = tonic::Response::new(proto::SelectNetworksResponse {});
            if !others.is_empty() {
                response = c.deselect_networks(request(others, false)).await?;
            }
            if let Some(id) = id {
                response = c.select_networks(request(vec![id], true)).await?;
            }
            Ok(response)
        });
        self.finish_selection(title, call, cx);
    }

    fn finish_selection(
        &mut self,
        title: SharedString,
        call: Call<tonic::Response<proto::SelectNetworksResponse>>,
        cx: &mut Context<Self>,
    ) {
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = call.await;
            let _ = this.update(cx, |this, cx| {
                if let Err(err) = result {
                    this.pending_networks.clear();
                    this.show_error(title, err, cx);
                }
                this.load_networks(cx);
            });
        })
        .detach();
    }

    // ---- Profiles ---------------------------------------------------------

    pub fn switch_profile(&mut self, id: String, connect: bool, cx: &mut Context<Self>) {
        if self.active_id() == id || self.features.contains(Features::NO_PROFILES) {
            return;
        }
        self.flush_config(cx);
        let was_running = matches!(self.status, Status::Connected | Status::Connecting)
            || self.status.needs_login();
        let daemon = self.daemon.clone();
        let username = self.username.clone();
        self.start_action(
            Action::Switching { connect },
            "profile.error.switchTitle",
            cx,
            async move |this, cx| {
                let request = proto::SwitchProfileRequest {
                    profile_name: Some(id),
                    username: Some(username.clone()),
                };
                let id = daemon
                    .call(|mut c| async move { c.switch_profile(request).await })
                    .await?
                    .into_inner()
                    .id;
                if let Err(err) = prefs::set_active_profile(&id) {
                    log::warn!("store active profile: {err}");
                }
                if was_running {
                    daemon.call(down).await?;
                }
                let _ = this.update(cx, |this, cx| {
                    this.config = None;
                    this.load_profiles(cx);
                });
                if connect {
                    let _ = this.update(cx, |this, cx| this.enter_connecting(true, cx));
                    daemon.call(|c| up(c, id, username)).await?;
                }
                Ok(())
            },
        );
    }

    /// Runs a profile operation, then reloads the list.
    fn profile_op<T, F, Fut>(
        &mut self,
        error_title: &'static str,
        f: F,
        done: impl FnOnce(&mut Self, T, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) where
        T: Send + 'static,
        F: FnOnce(Client) -> Fut,
        Fut: Future<Output = Result<T, tonic::Status>> + Send + 'static,
    {
        let call = self.daemon.call(f);
        cx.spawn(async move |this, cx| {
            let result = call.await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(value) => done(this, value, cx),
                    Err(err) => this.show_error(t(error_title), err, cx),
                }
                this.load_profiles(cx);
            });
        })
        .detach();
    }

    pub fn add_profile(&mut self, name: String, url: Option<String>, cx: &mut Context<Self>) {
        let username = self.username.clone();
        self.profile_op(
            "profile.error.createTitle",
            |mut c| async move {
                let id = c
                    .add_profile(proto::AddProfileRequest {
                        username: username.clone(),
                        profile_name: name,
                    })
                    .await?
                    .into_inner()
                    .id;
                if let Some(management_url) = url {
                    c.set_config(proto::SetConfigRequest {
                        username,
                        profile_name: id.clone(),
                        management_url,
                        ..Default::default()
                    })
                    .await?;
                }
                Ok(id)
            },
            |this, id, cx| this.switch_profile(id, false, cx),
            cx,
        );
    }

    pub fn rename_profile(&mut self, id: String, name: String, cx: &mut Context<Self>) {
        let request = proto::RenameProfileRequest {
            username: self.username.clone(),
            handle: id,
            new_profile_name: name,
        };
        self.profile_op(
            "profile.error.editTitle",
            |mut c| async move { c.rename_profile(request).await },
            |_, _, _| {},
            cx,
        );
    }

    pub fn remove_profile(&mut self, id: String, cx: &mut Context<Self>) {
        let request = proto::RemoveProfileRequest {
            username: self.username.clone(),
            profile_name: id.clone(),
        };
        self.profile_op(
            "profile.error.deleteTitle",
            |mut c| async move { c.remove_profile(request).await },
            move |_, _, _| {
                if let Err(err) = prefs::remove_profile_state(&id) {
                    log::warn!("remove profile state: {err}");
                }
            },
            cx,
        );
    }

    pub fn deregister_profile(&mut self, id: String, cx: &mut Context<Self>) {
        let request = proto::LogoutRequest {
            profile_name: Some(id),
            username: Some(self.username.clone()),
        };
        self.profile_op(
            "profile.error.deregisterTitle",
            |mut c| async move { c.logout(request).await },
            |_, _, _| {},
            cx,
        );
    }

    // ---- Settings ---------------------------------------------------------

    /// Applies an edit locally and schedules it to be saved.
    pub fn edit_config(
        &mut self,
        cx: &mut Context<Self>,
        edit: impl FnOnce(&mut proto::GetConfigResponse, &mut proto::SetConfigRequest),
    ) {
        let (profile_name, username) = (self.active_id(), self.username.clone());
        let Some(config) = self.config.as_mut() else {
            return;
        };
        let request = self
            .pending_config
            .get_or_insert_with(|| proto::SetConfigRequest {
                profile_name,
                username,
                ..Default::default()
            });
        edit(config, request);
        self.save_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SAVE_DEBOUNCE).await;
            let _ = this.update(cx, |this, cx| this.flush_config(cx));
        }));
        cx.notify();
    }

    pub fn set_flag(&mut self, flag: Flag, value: bool, cx: &mut Context<Self>) {
        if self.managed(flag) {
            return;
        }
        self.edit_config(cx, |config, request| {
            Settings::from(flag).write(value, config, request);
            let excluded = Settings::excluded_by(flag, value) & Settings::on(config);
            excluded.write(false, config, request);
        });
    }

    pub fn set_management_url(&mut self, url: String, cx: &mut Context<Self>) {
        self.edit_config(cx, |config, request| {
            config.management_url = url.clone();
            request.management_url = url;
        });
        self.flush_config(cx);
    }

    pub fn flush_config(&mut self, cx: &mut Context<Self>) {
        let Some(request) = self.pending_config.take() else {
            return;
        };
        let new_server = !request.management_url.is_empty();
        let call = self
            .daemon
            .call(|mut c| async move { c.set_config(request).await });
        cx.spawn(async move |this, cx| {
            let result = call.await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(_) if new_server && !matches!(this.status, Status::Idle) => {
                        this.reconnect(cx)
                    }
                    Ok(_) => {}
                    Err(err) => this.show_error(t("settings.error.saveTitle"), err, cx),
                }
                // Also reverts what was refused.
                this.load_config(cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn reconnect(&mut self, cx: &mut Context<Self>) {
        let daemon = self.daemon.clone();
        let (id, username) = (self.active_id(), self.username.clone());
        self.start_action(
            Action::Switching { connect: true },
            "connect.error.connectTitle",
            cx,
            async move |this, cx| {
                daemon.call(down).await?;
                let _ = this.update(cx, |this, cx| this.enter_connecting(true, cx));
                daemon.call(|c| up(c, id, username)).await
            },
        );
    }

    pub fn edit_prefs(&mut self, cx: &mut Context<Self>, edit: impl FnOnce(&mut Prefs)) {
        let before = self.prefs.clone();
        edit(&mut self.prefs);
        if self.prefs == before {
            return;
        }
        if self.prefs.language != before.language {
            self.apply_language();
        }
        if let Err(err) = self.prefs.save() {
            log::warn!("save preferences: {err}");
        }
        self.link.send(&Report::PreferencesChanged);
        cx.notify();
        cx.refresh_windows();
    }

    pub fn apply_language(&self) {
        i18n::apply(self.prefs.language.as_deref());
    }

    // ---- Dialogs and notifications ----------------------------------------

    pub fn modal(&self, in_settings: bool) -> Option<&Modal> {
        self.modal
            .as_ref()
            .filter(|_| self.modal_in_settings == in_settings)
    }

    pub fn show_modal(&mut self, modal: Modal, cx: &mut Context<Self>) {
        self.modal_in_settings =
            self.settings_window.is_some() && cx.active_window() == self.settings_window;
        if !self.modal_in_settings && self.main_window.is_none() {
            cx.emit(AppEvent::ShowMain);
        }
        self.modal = Some(modal);
        cx.notify();
    }

    pub fn confirm(
        &mut self,
        title: SharedString,
        message: SharedString,
        confirm: SharedString,
        danger: bool,
        cx: &mut Context<Self>,
        action: impl Fn(&mut Self, &mut Context<Self>) + 'static,
    ) {
        self.show_modal(
            Modal::Confirm {
                title,
                message,
                confirm,
                danger,
                action: Rc::new(action),
            },
            cx,
        );
    }

    pub fn dismiss_modal(&mut self, cx: &mut Context<Self>) {
        if matches!(self.modal, Some(Modal::Login { .. })) {
            return self.cancel_login(cx);
        }
        self.modal = None;
        cx.notify();
    }

    pub fn accept_modal(&mut self, cx: &mut Context<Self>) {
        if let Some(Modal::Confirm { action, .. }) = self.modal.take() {
            action(self, cx);
        }
        cx.notify();
    }

    pub fn show_error(&mut self, title: SharedString, err: DaemonError, cx: &mut Context<Self>) {
        log::warn!("{title}: {err}");
        let message = match err.reason {
            Reason::Unreachable => t("error.daemon_unreachable"),
            Reason::AccessDenied => t("error.daemon_access_denied"),
            Reason::PrivilegeRequired if err.message.is_empty() => t("error.privilege_required"),
            Reason::SessionHeld => t("error.session_held"),
            Reason::NotProfileOwner => t("error.not_profile_owner"),
            Reason::ProfileUnowned => t("error.profile_unowned"),
            _ if err.message.is_empty() => t("error.unknown"),
            _ => err.message.into(),
        };
        // Do not open a window on somebody who only used the tray.
        if self.main_window.is_none() && self.settings_window.is_none() {
            return self.notify(title, message);
        }
        self.show_modal(
            Modal::Error {
                title,
                message,
                command: err.command.map(Into::into),
            },
            cx,
        );
    }

    fn notify(&self, title: SharedString, body: SharedString) {
        self.link.send(&Report::Notify {
            title: title.to_string(),
            body: body.to_string(),
        });
    }

    /// Saves pending changes, then has the tray process disconnect and quit.
    pub fn quit(&mut self, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.quitting, true) {
            return;
        }
        self.action_task = None;
        self.save_task = None;
        let save = self.pending_config.take().map(|request| {
            self.daemon
                .call(|mut c| async move { c.set_config(request).await })
        });
        let link = self.link.clone();
        cx.spawn(async move |_, cx| {
            if let Some(save) = save {
                let timeout = cx.background_executor().timer(QUIT_SAVE_TIMEOUT);
                match futures::future::select(save, Box::pin(timeout)).await {
                    futures::future::Either::Left((Err(err), _)) => {
                        log::warn!("save settings on quit: {err}");
                    }
                    futures::future::Either::Left(_) => {}
                    futures::future::Either::Right(_) => {
                        log::warn!("save settings on quit: timed out");
                    }
                }
            }
            link.send(&Report::Quit);
            cx.update(|cx| cx.quit());
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn follows_a_connection_attempt() {
        use ConnectStep::*;
        let failed = [
            Status::NeedsLogin,
            Status::LoginFailed,
            Status::SessionExpired,
        ];
        for seen in [false, true] {
            for on_demand in [false, true] {
                assert_eq!(connect_step(Status::Connected, on_demand, seen), Finish);
                assert_eq!(connect_step(Status::Connecting, on_demand, seen), Progress);
            }
            for status in failed {
                assert_eq!(connect_step(status, true, seen), Login);
            }
        }
        // After a sign-in, a refusal ends the attempt instead of signing in again.
        for status in failed.into_iter().chain([Status::Idle]) {
            assert_eq!(connect_step(status, false, true), Finish);
            // Until the attempt shows, this may be the state it started from.
            assert_eq!(connect_step(status, false, false), Wait);
        }
    }

    #[test]
    fn only_opens_web_urls() {
        assert!(is_web_url("https://x") && !is_web_url("file:///etc/passwd"));
    }
}
