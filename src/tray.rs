//! StatusNotifierItem tray icon.

use bitflags::bitflags;
use ksni::{
    TrayMethods as _,
    menu::{CheckmarkItem, StandardItem, SubMenu},
};
use tokio::sync::mpsc::UnboundedSender;

use crate::{
    assets::Embedded,
    desktop,
    i18n::{SharedString, t, tf},
    ipc::Command,
    model::{Action, ActiveProfile, Features, Status, Toggle, remaining_label},
    resident::{Message, Resident},
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExitNode {
    pub id: String,
    pub selected: bool,
}

bitflags! {
    /// What the menu offers.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    struct Offer: u8 {
        const CONNECT = 1;
        const DISCONNECT = 1 << 1;
        /// Show "Disconnect" even if it cannot be used right now.
        const CONNECTED = 1 << 2;
        const PROFILES = 1 << 3;
        const EXIT_NODES = 1 << 4;
        const SETTINGS = 1 << 5;
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Choice {
    id: String,
    label: String,
    checked: bool,
}

/// Everything the tray shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Model {
    icon: &'static str,
    dot: &'static str,
    status: SharedString,
    offer: Offer,
    profiles: Vec<Choice>,
    email: Option<String>,
    session: Option<SharedString>,
    exit_nodes: Vec<ExitNode>,
    daemon_version: String,
    /// Forces new labels after a language change.
    language: Option<String>,
}

impl Model {
    pub fn new(state: &Resident) -> Self {
        let status = state.status;
        let transition = !matches!(state.action, Action::None);
        let (icon, dot, key) = match status {
            Status::Unavailable | Status::Outdated => {
                ("error", "offline", "tray.status.daemonUnavailable")
            }
            Status::AccessDenied => ("error", "offline", "tray.status.daemonAccessDenied"),
            _ if state.action == Action::Disconnecting => {
                ("connecting", "connecting", "connect.status.disconnecting")
            }
            _ if transition => ("connecting", "connecting", "tray.status.connecting"),
            Status::Connected => ("connected", "connected", "tray.status.connected"),
            Status::Connecting => ("connecting", "connecting", "tray.status.connecting"),
            Status::NeedsLogin => ("needs-login", "connecting", "tray.status.needsLogin"),
            Status::SessionExpired => ("needs-login", "connecting", "tray.status.sessionExpired"),
            Status::LoginFailed => ("error", "error", "tray.status.loginFailed"),
            Status::Idle | Status::Unknown => ("disconnected", "idle", "tray.status.disconnected"),
        };
        let toggle = Toggle::new(status, state.action, state.cancellable);
        let running = toggle.on || toggle.busy;
        let active = state.active.id();
        let online = !status.offline();
        let mut offer = Offer::empty();
        offer.set(Offer::CONNECT, toggle.enabled && !running);
        offer.set(Offer::DISCONNECT, toggle.enabled && running);
        offer.set(Offer::CONNECTED, status == Status::Connected);
        offer.set(Offer::SETTINGS, online);
        offer.set(
            Offer::PROFILES,
            online && !state.features.contains(Features::NO_PROFILES),
        );
        offer.set(
            Offer::EXIT_NODES,
            state.connected()
                && !state.client_routes_disabled
                && !state.features.contains(Features::NO_NETWORKS)
                && !state.exit_nodes.is_empty(),
        );
        Self {
            icon,
            dot,
            status: t(key),
            offer,
            profiles: state
                .profiles
                .iter()
                .map(|p| Choice {
                    id: p.id.clone(),
                    label: p.name.clone(),
                    checked: active == Some(&p.id),
                })
                .collect(),
            email: match &state.active {
                ActiveProfile::Own(profile) => profile.email.clone(),
                ActiveProfile::Foreign => Some(t("profile.ownedByAnother.name").to_string()),
                ActiveProfile::Unknown => None,
            },
            session: state.session_remaining().filter(|s| *s > 0).map(|s| {
                tf(
                    "tray.session.expiresIn",
                    &[("remaining", &remaining_label(s))],
                )
            }),
            exit_nodes: state.exit_nodes.clone(),
            daemon_version: state.daemon_version.clone(),
            language: state.prefs.language.clone(),
        }
    }
}

pub struct Tray {
    model: Model,
    messages: UnboundedSender<Message>,
}

impl Tray {
    pub fn set_model(&mut self, model: Model) {
        self.model = model;
    }

    fn send(&self, command: Command) {
        let _ = self.messages.send(Message::Command(command));
    }
}

/// `_` marks access keys in D-Bus menus.
fn escape(label: &str) -> String {
    label.replace('_', "__")
}

fn item(label: &str, command: Command) -> StandardItem<Tray> {
    StandardItem {
        label: escape(label),
        activate: Box::new(move |tray: &mut Tray| tray.send(command.clone())),
        ..Default::default()
    }
}

fn info(label: &str) -> StandardItem<Tray> {
    StandardItem {
        label: escape(label),
        enabled: false,
        ..Default::default()
    }
}

fn choice(choice: &Choice, command: Command) -> ksni::MenuItem<Tray> {
    CheckmarkItem {
        label: escape(&choice.label),
        checked: choice.checked,
        activate: Box::new(move |tray: &mut Tray| tray.send(command.clone())),
        ..Default::default()
    }
    .into()
}

fn asset(path: &str) -> Vec<u8> {
    Embedded::get(path)
        .map(|file| file.data.into_owned())
        .unwrap_or_default()
}

fn decode_icon(png: &[u8]) -> Option<ksni::Icon> {
    let image = image::load_from_memory_with_format(png, image::ImageFormat::Png)
        .ok()?
        .into_rgba8();
    let (width, height) = image.dimensions();
    let mut data = image.into_raw();
    for pixel in data.as_chunks_mut::<4>().0 {
        pixel.rotate_right(1); // RGBA to ARGB
    }
    Some(ksni::Icon {
        width: width as i32,
        height: height as i32,
        data,
    })
}

impl ksni::Tray for Tray {
    fn id(&self) -> String {
        crate::prefs::APP_ID.into()
    }

    fn title(&self) -> String {
        "Rondine".into()
    }

    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        let variant = if panel_is_dark() { "mono-dark" } else { "mono" };
        decode_icon(&asset(&format!("tray/{}-{variant}.png", self.model.icon)))
            .into_iter()
            .collect()
    }

    fn tool_tip(&self) -> ksni::ToolTip {
        ksni::ToolTip {
            title: t("tray.tooltip").to_string(),
            description: self.model.status.to_string(),
            ..Default::default()
        }
    }

    fn activate(&mut self, _x: i32, _y: i32) {
        self.send(Command::Open);
    }

    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        let m = &self.model;
        let separator = || ksni::MenuItem::Separator;
        let mut menu: Vec<ksni::MenuItem<Self>> = vec![
            StandardItem {
                icon_data: asset(&format!("tray/dot-{}.png", m.dot)),
                ..info(&m.status)
            }
            .into(),
            separator(),
        ];
        if m.offer.intersects(Offer::DISCONNECT | Offer::CONNECTED) {
            menu.push(
                StandardItem {
                    enabled: m.offer.contains(Offer::DISCONNECT),
                    ..item(&t("tray.menu.disconnect"), Command::Disconnect)
                }
                .into(),
            );
        } else {
            menu.push(
                StandardItem {
                    enabled: m.offer.contains(Offer::CONNECT),
                    ..item(&t("tray.menu.connect"), Command::Connect)
                }
                .into(),
            );
        }
        menu.push(separator());
        if m.offer.contains(Offer::PROFILES) {
            let mut submenu: Vec<ksni::MenuItem<Self>> = m
                .profiles
                .iter()
                .map(|p| choice(p, Command::SwitchProfile(p.id.clone())))
                .collect();
            submenu.push(separator());
            submenu.push(item(&t("tray.menu.manageProfiles"), Command::ManageProfiles).into());
            menu.push(
                SubMenu {
                    label: escape(&t("tray.menu.profiles")),
                    submenu,
                    ..Default::default()
                }
                .into(),
            );
        }
        for line in m
            .email
            .iter()
            .map(String::as_str)
            .chain(m.session.as_deref())
        {
            menu.push(info(line).into());
        }
        menu.push(separator());
        menu.push(item(&t("tray.menu.open"), Command::Open).into());
        let any = m.exit_nodes.iter().any(|n| n.selected);
        let none = Choice {
            id: String::new(),
            label: t("exitNodes.none").to_string(),
            checked: !any,
        };
        menu.push(
            SubMenu {
                label: escape(&t("tray.menu.exitNode")),
                enabled: m.offer.contains(Offer::EXIT_NODES),
                submenu: std::iter::once(choice(&none, Command::ExitNode(None)))
                    .chain(m.exit_nodes.iter().map(|n| {
                        let node = Choice {
                            id: String::new(),
                            label: n.id.clone(),
                            checked: n.selected,
                        };
                        choice(&node, Command::ExitNode(Some(n.id.clone())))
                    }))
                    .collect(),
                ..Default::default()
            }
            .into(),
        );
        menu.push(separator());
        menu.push(
            StandardItem {
                enabled: m.offer.contains(Offer::SETTINGS),
                ..item(&t("tray.menu.settings"), Command::Settings)
            }
            .into(),
        );
        let daemon = if m.daemon_version.is_empty() {
            t("tray.menu.versionUnknown").to_string()
        } else {
            m.daemon_version.clone()
        };
        menu.push(
            SubMenu {
                label: escape(&t("tray.menu.about")),
                submenu: vec![
                    item(
                        &t("tray.menu.github"),
                        Command::OpenUrl("https://github.com/netbirdio/netbird".into()),
                    )
                    .into(),
                    item(
                        &t("tray.menu.documentation"),
                        Command::OpenUrl("https://docs.netbird.io".into()),
                    )
                    .into(),
                    separator(),
                    info(&tf(
                        "tray.menu.guiVersion",
                        &[("version", env!("CARGO_PKG_VERSION"))],
                    ))
                    .into(),
                    info(&tf("tray.menu.daemonVersion", &[("version", &daemon)])).into(),
                ],
                ..Default::default()
            }
            .into(),
        );
        menu.push(separator());
        menu.push(item(&t("tray.menu.quit"), Command::Quit).into());
        menu
    }
}

/// Shows the icon until the returned handle is shut down.
pub async fn spawn(
    model: Model,
    messages: UnboundedSender<Message>,
) -> Result<ksni::Handle<Tray>, ksni::Error> {
    Tray { model, messages }
        // Registers late if the desktop's tray host is not up yet.
        .assume_sni_available(true)
        // Flatpak does not allow owning the well-known name.
        .disable_dbus_name(crate::prefs::sandboxed())
        .spawn()
        .await
}

// ---- Panel colour ---------------------------------------------------------

/// Trays report no colour scheme. Plasma's is read from its configuration;
/// other desktops nearly always have a dark panel.
fn panel_is_dark() -> bool {
    let kde = std::env::var("XDG_CURRENT_DESKTOP")
        .is_ok_and(|d| d.split(':').any(|d| d.eq_ignore_ascii_case("kde")));
    if !kde {
        return true;
    }
    let config = crate::prefs::host_config_home();
    let style = ini_value(&config.join("plasmarc"), "[Theme]", "name")
        .filter(|name| !name.is_empty() && !name.starts_with('.') && !name.contains('/'))
        .and_then(|name| {
            std::iter::once(desktop::data_home())
                .chain(desktop::system_data_dirs())
                .find_map(|dir| {
                    window_colour(&dir.join("plasma/desktoptheme").join(&name).join("colors"))
                })
        });
    style
        .or_else(|| window_colour(&config.join("kdeglobals")))
        .is_none_or(|[r, g, b]| (299 * r + 587 * g + 114 * b) / 1000 < 128)
}

fn window_colour(path: &std::path::Path) -> Option<[u32; 3]> {
    let value = ini_value(path, "[Colors:Window]", "BackgroundNormal")?;
    let channels: Vec<u32> = value
        .split(',')
        .map(|v| v.trim().parse().ok().filter(|v| *v < 256))
        .collect::<Option<_>>()?;
    channels.try_into().ok()
}

fn ini_value(path: &std::path::Path, group: &str, key: &str) -> Option<String> {
    let content = std::fs::read_to_string(path).ok()?;
    let mut in_group = false;
    for line in content.lines().map(str::trim) {
        if line.starts_with('[') {
            in_group = line == group;
        } else if in_group
            && let Some((name, value)) = line.split_once('=')
            && name.trim() == key
        {
            return Some(value.trim().to_string());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_icon_decodes() {
        for state in [
            "connected",
            "connecting",
            "disconnected",
            "error",
            "needs-login",
        ] {
            for variant in ["mono", "mono-dark"] {
                let icon = decode_icon(&asset(&format!("tray/{state}-{variant}.png"))).unwrap();
                assert_eq!(icon.data.len(), (icon.width * icon.height * 4) as usize);
            }
        }
        for dot in ["connected", "connecting", "error", "idle", "offline"] {
            assert!(!asset(&format!("tray/dot-{dot}.png")).is_empty());
        }
    }
}
