//! The settings window.

use std::{net::ToSocketAddrs, time::Duration};

use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Decorations, Entity, FocusHandle, FontWeight,
    InteractiveElement as _, IntoElement, KeyDownEvent, ParentElement as _, Pixels, Render, Role,
    SharedString, Size, StatefulInteractiveElement as _, Styled as _, Subscription, Task, Window,
    component::{
        TitleBar,
        button::Button,
        input::{Input, InputEvent, InputState},
        menu::{DropdownMenu as _, PopupMenuItem},
        spinner::Spinner,
    },
    div, img,
    prelude::FluentBuilder as _,
    px, size,
};

use super::{modals, widgets::*};
use crate::{
    i18n::{self, t, tf},
    model::{self, ActiveProfile, Features, Flag, Profile, Settings},
    prefs::{self, ThemePref},
    state::{AppState, Tab},
    theme::{self, Palette},
};

/// What the daemon returns in place of a configured key.
const PSK_MASK: &str = "**********";
const MTU_RANGE: std::ops::RangeInclusive<i64> = 576..=8192;
const REACHABILITY_TIMEOUT: Duration = Duration::from_secs(5);

pub fn window_size() -> Size<Pixels> {
    size(px(900.), px(660.))
}

const TABS: &[(Tab, &str, &str)] = &[
    (Tab::General, "sliders-horizontal", "settings.tabs.general"),
    (Tab::Network, "network", "settings.tabs.network"),
    (Tab::Security, "shield", "settings.tabs.security"),
    (Tab::Profiles, "circle-user", "settings.tabs.profiles"),
    (
        Tab::RemoteAccess,
        "square-terminal",
        "settings.tabs.remoteAccess",
    ),
    (Tab::Advanced, "bolt", "settings.tabs.advanced"),
    (Tab::About, "info", "settings.tabs.about"),
];

/// Choice between NetBird Cloud and a self-hosted server.
struct ServerField {
    cloud: bool,
    url: Entity<InputState>,
    error: Option<&'static str>,
    /// The check under way; closing the dialog it belongs to cancels it.
    check: Option<Task<()>>,
    /// Address that could not be reached; submitting it again goes ahead.
    unreachable: Option<String>,
}

impl ServerField {
    fn new(window: &mut Window, cx: &mut Context<SettingsWindow>) -> Self {
        let placeholder = t("settings.general.management.urlPlaceholder");
        Self {
            cloud: true,
            url: cx.new(|cx| InputState::new(window, cx).placeholder(placeholder)),
            error: None,
            check: None,
            unreachable: None,
        }
    }

    fn checking(&self) -> bool {
        self.check.is_some()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ServerOwner {
    General,
    ProfileDialog,
}

struct ProfileDialog {
    /// `None` when creating.
    editing: Option<String>,
    name: Entity<InputState>,
    server: ServerField,
    name_missing: bool,
    _subscription: Subscription,
}

/// Values the text fields were last filled from.
#[derive(Clone, PartialEq)]
struct Synced {
    management_url: String,
    interface: String,
    port: i64,
    mtu: i64,
    psk: String,
}

pub struct SettingsWindow {
    state: Entity<AppState>,
    tab: Tab,
    synced: Option<Synced>,
    server: ServerField,
    interface: Entity<InputState>,
    port: Entity<InputState>,
    mtu: Entity<InputState>,
    psk: Entity<InputState>,
    autostart: bool,
    dialog: Option<ProfileDialog>,
    focus: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

fn parse_in(text: &str, range: std::ops::RangeInclusive<i64>) -> Option<i64> {
    text.trim().parse().ok().filter(|v| range.contains(v))
}

/// Whether anything accepts TCP connections at `url`.
fn reachable(url: &str) -> bool {
    let (rest, default_port) = match url.strip_prefix("http://") {
        Some(rest) => (rest, 80),
        None => (url.trim_start_matches("https://"), 443),
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    let target = if authority.contains(':') {
        authority.to_string()
    } else {
        format!("{authority}:{default_port}")
    };
    target.to_socket_addrs().is_ok_and(|mut addresses| {
        addresses.any(|a| std::net::TcpStream::connect_timeout(&a, REACHABILITY_TIMEOUT).is_ok())
    })
}

impl SettingsWindow {
    pub fn new(
        state: Entity<AppState>,
        tab: Tab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let server = ServerField::new(window, cx);
        let mut input = || cx.new(|cx| InputState::new(window, cx));
        let (interface, port, mtu) = (input(), input(), input());
        let psk = cx.new(|cx| InputState::new(window, cx).masked(true));
        let redraw = |_: &mut Self,
                      _: Entity<InputState>,
                      _: &InputEvent,
                      cx: &mut Context<Self>| { cx.notify() };
        let subscriptions = vec![
            cx.observe_in(&state, window, |this, _, window, cx| {
                this.sync(window, cx);
                cx.notify();
            }),
            cx.observe_window_appearance(window, |this, _, cx| {
                let preference = this.state.read(cx).prefs.theme;
                theme::apply(preference, cx);
            }),
            cx.subscribe(&interface, redraw),
            cx.subscribe(&port, redraw),
            cx.subscribe(&mtu, redraw),
            cx.subscribe(&psk, redraw),
            cx.subscribe(&server.url, |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    this.server.error = None;
                    this.server.unreachable = None;
                }
                cx.notify();
            }),
        ];
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        let mut this = Self {
            state,
            tab,
            synced: None,
            server,
            interface,
            port,
            mtu,
            psk,
            autostart: prefs::autostart_enabled(),
            dialog: None,
            focus,
            _subscriptions: subscriptions,
        };
        this.sync(window, cx);
        this
    }

    pub fn show_tab(&mut self, tab: Tab, cx: &mut Context<Self>) {
        self.tab = tab;
        cx.notify();
    }

    /// Fills the text fields whose value changed in the daemon, leaving the
    /// others alone so that typing is not interrupted.
    fn sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(config) = &self.state.read(cx).config else {
            return;
        };
        let new = Synced {
            management_url: config.management_url.clone(),
            interface: config.interface_name.clone(),
            port: config.wireguard_port,
            mtu: config.mtu,
            psk: config.pre_shared_key.clone(),
        };
        let old = self.synced.replace(new.clone());
        if old.as_ref() == Some(&new) {
            return;
        }
        let mut fill = |input: &Entity<InputState>, changed: bool, value: String| {
            if changed && *input.read(cx).value() != value {
                input.update(cx, |input, cx| input.set_value(value, window, cx));
            }
        };
        let changed =
            |same: fn(&Synced, &Synced) -> bool| old.as_ref().is_none_or(|old| !same(old, &new));
        fill(
            &self.interface,
            changed(|a, b| a.interface == b.interface),
            new.interface.clone(),
        );
        fill(
            &self.port,
            changed(|a, b| a.port == b.port),
            new.port.to_string(),
        );
        fill(
            &self.mtu,
            changed(|a, b| a.mtu == b.mtu),
            new.mtu.to_string(),
        );
        fill(&self.psk, changed(|a, b| a.psk == b.psk), new.psk.clone());
        if changed(|a, b| a.management_url == b.management_url) {
            let cloud = model::is_cloud_url(&new.management_url);
            let url = if cloud {
                String::new()
            } else {
                new.management_url.clone()
            };
            fill(&self.server.url, true, url);
            self.server.cloud = cloud;
            self.server.error = None;
            self.server.unreachable = None;
        }
    }

    fn on_key(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        if event.keystroke.key != "escape" {
            return;
        }
        if self.state.read(cx).modal(true).is_some() {
            self.state.update(cx, |state, cx| state.dismiss_modal(cx));
        } else {
            self.dialog = None;
        }
        cx.notify();
    }

    // ---- Building blocks --------------------------------------------------

    /// A labelled row with a control on the right.
    fn setting(
        &self,
        label: &str,
        help: &str,
        note: Option<SharedString>,
        control: impl IntoElement,
        cx: &App,
    ) -> gpui_kit::Div {
        let p = Palette::of(cx);
        row()
            .py_3()
            .gap_6()
            .child(
                column()
                    .flex_1()
                    .min_w_0()
                    .gap_0p5()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(p.title())
                            .child(t(label)),
                    )
                    .child(div().text_sm().text_color(p.muted()).child(t(help)))
                    .when_some(note, |s, note| {
                        s.child(div().text_xs().text_color(p.yellow).child(note))
                    }),
            )
            .child(control)
    }

    /// A switch for a daemon setting. `inverted` ones are stored as "disable".
    fn flag(
        &self,
        flag: Flag,
        inverted: bool,
        enabled: bool,
        key: &str,
        cx: &mut Context<Self>,
    ) -> gpui_kit::Div {
        let state = self.state.read(cx);
        let on = state
            .config
            .as_ref()
            .is_some_and(|config| Settings::on(config).contains(flag.into()) != inverted);
        let managed = state.managed(flag);
        let note = if managed {
            Some(t("error.settings_managed_by_mdm"))
        } else {
            state
                .pending_reconnect(flag)
                .then(|| t("settings.pendingReconnect"))
        };
        let enabled = enabled && !managed && state.config.is_some();
        let label = format!("{key}.label");
        let entity = self.state.clone();
        let control = switch(
            SharedString::from(label.clone()),
            t(&label),
            on,
            enabled,
            22.,
            cx,
            move |_, _, cx| entity.update(cx, |state, cx| state.set_flag(flag, on == inverted, cx)),
        );
        self.setting(&label, &format!("{key}.help"), note, control, cx)
            .when(!enabled, |s| s.opacity(0.6))
    }

    /// A switch for something this program stores itself.
    fn local_switch(
        &self,
        key: &str,
        on: bool,
        enabled: bool,
        cx: &mut Context<Self>,
        set: impl Fn(&mut Self, bool, &mut Context<Self>) + 'static,
    ) -> gpui_kit::Div {
        let label = format!("{key}.label");
        let view = cx.entity();
        let control = switch(
            SharedString::from(label.clone()),
            t(&label),
            on,
            enabled,
            22.,
            cx,
            move |_, _, cx| {
                view.update(cx, |this, cx| {
                    set(this, !on, cx);
                    cx.notify();
                })
            },
        );
        self.setting(&label, &format!("{key}.help"), None, control, cx)
            .when(!enabled, |s| s.opacity(0.6))
    }

    fn section(title: &str, cx: &App) -> gpui_kit::Div {
        div()
            .pt_4()
            .pb_1()
            .text_xs()
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(Palette::of(cx).gray(400))
            .child(t(title))
    }

    fn field_error(text: SharedString, cx: &App) -> gpui_kit::Div {
        div().text_xs().text_color(Palette::of(cx).red).child(text)
    }

    // ---- Management server ------------------------------------------------

    fn server_field(&self, owner: ServerOwner, cx: &mut Context<Self>) -> Option<gpui_kit::Div> {
        let field = self.server_of(owner)?;
        let p = Palette::of(cx);
        let view = cx.entity();
        let enabled = owner == ServerOwner::ProfileDialog
            || !self.state.read(cx).managed(Settings::ManagementUrl);
        let unreachable = match owner {
            ServerOwner::General => "settings.general.management.urlUnreachable",
            ServerOwner::ProfileDialog => "profile.dialog.urlUnreachable",
        };
        Some(
            column()
                .gap_2()
                .child(
                    segmented(
                        match owner {
                            ServerOwner::General => "server",
                            ServerOwner::ProfileDialog => "profile-server",
                        },
                        &[
                            (true, t("settings.general.management.cloud")),
                            (false, t("settings.general.management.selfHosted")),
                        ],
                        field.cloud,
                        enabled,
                        cx,
                        move |cloud, _, cx| {
                            view.update(cx, |this, cx| this.choose_server(owner, cloud, cx))
                        },
                    )
                    .self_start(),
                )
                .when(!field.cloud, |s| {
                    s.child(Input::new(&field.url).disabled(!enabled))
                })
                .when_some(field.error, |s, key| s.child(Self::field_error(t(key), cx)))
                .when(field.unreachable.is_some(), |s| {
                    s.child(div().text_xs().text_color(p.yellow).child(t(unreachable)))
                }),
        )
    }

    fn server_of(&self, owner: ServerOwner) -> Option<&ServerField> {
        match owner {
            ServerOwner::General => Some(&self.server),
            ServerOwner::ProfileDialog => self.dialog.as_ref().map(|d| &d.server),
        }
    }

    fn server_mut(&mut self, owner: ServerOwner) -> Option<&mut ServerField> {
        match owner {
            ServerOwner::General => Some(&mut self.server),
            ServerOwner::ProfileDialog => self.dialog.as_mut().map(|d| &mut d.server),
        }
    }

    fn choose_server(&mut self, owner: ServerOwner, cloud: bool, cx: &mut Context<Self>) {
        let self_hosted_now = self
            .synced
            .as_ref()
            .is_some_and(|s| !model::is_cloud_url(&s.management_url));
        if owner == ServerOwner::General && cloud && self_hosted_now {
            // Leaving a working server deserves a question first.
            self.state.update(cx, |state, cx| {
                state.confirm(
                    t("settings.general.management.switchCloudTitle"),
                    t("settings.general.management.switchCloudMessage"),
                    t("settings.general.management.switchCloudConfirm"),
                    false,
                    cx,
                    |state, cx| {
                        state.set_management_url(model::CLOUD_MANAGEMENT_URL.to_string(), cx)
                    },
                )
            });
            return;
        }
        if let Some(field) = self.server_mut(owner) {
            field.cloud = cloud;
            field.error = None;
            field.unreachable = None;
        }
        cx.notify();
    }

    /// Validates the address, then calls `done` with it, or with `None` for the
    /// cloud. An unreachable server is only a warning: it is accepted when
    /// submitted a second time.
    fn check_server(
        &mut self,
        owner: ServerOwner,
        cx: &mut Context<Self>,
        done: impl FnOnce(&mut Self, Option<String>, &mut Context<Self>) + 'static,
    ) {
        let Some(field) = self.server_of(owner) else {
            return;
        };
        if field.checking() {
            return;
        }
        if field.cloud {
            return done(self, None, cx);
        }
        let url = model::normalize_management_url(&field.url.read(cx).value());
        let Some(url) = url else {
            if let Some(field) = self.server_mut(owner) {
                field.error = Some("settings.general.management.urlError");
            }
            return cx.notify();
        };
        if field.unreachable.as_ref() == Some(&url) {
            return done(self, Some(url), cx);
        }
        let active = |this: &Self, cx: &App| {
            let state = this.state.read(cx);
            state.active_profile().map(|p| p.id.clone())
        };
        let profile = active(self, cx);
        let probe = url.clone();
        let check = cx.background_spawn(async move { reachable(&probe) });
        let task = cx.spawn(async move |this, cx| {
            let ok = check.await;
            let _ = this.update(cx, |this, cx| {
                let same_profile =
                    owner == ServerOwner::ProfileDialog || active(this, cx) == profile;
                let Some(field) = this.server_of(owner) else {
                    return;
                };
                // The answer is worthless if the question changed meanwhile.
                let current = same_profile
                    && !field.cloud
                    && model::normalize_management_url(&field.url.read(cx).value()).as_ref()
                        == Some(&url);
                let Some(field) = this.server_mut(owner) else {
                    return;
                };
                field.check = None;
                if !current {
                    return cx.notify();
                }
                if ok {
                    done(this, Some(url), cx);
                } else {
                    field.unreachable = Some(url);
                }
                cx.notify();
            });
        });
        if let Some(field) = self.server_mut(owner) {
            field.check = Some(task);
        }
        cx.notify();
    }

    // ---- Tabs -------------------------------------------------------------

    fn general(&self, cx: &mut Context<Self>) -> gpui_kit::Div {
        let state = self.state.read(cx);
        let prefs = state.prefs.clone();
        let locked = state.features.contains(Features::NO_SETTINGS);
        let entity = self.state.clone();
        let theme_choice = segmented(
            "theme",
            &[
                (ThemePref::System, t("settings.general.theme.system")),
                (ThemePref::Light, t("settings.general.theme.light")),
                (ThemePref::Dark, t("settings.general.theme.dark")),
            ],
            prefs.theme,
            true,
            cx,
            move |choice, _, cx| {
                entity.update(cx, |state, cx| {
                    state.edit_prefs(cx, |prefs| prefs.theme = choice)
                });
                theme::apply(choice, cx);
            },
        );
        let languages = i18n::languages();
        let current = prefs.language.clone().unwrap_or_else(i18n::system_language);
        let current_name = languages
            .iter()
            .find(|l| l.code == current)
            .map_or_else(|| current.clone(), |l| l.display_name.clone());
        let entity = self.state.clone();
        let language = Button::new("language")
            .label(current_name)
            .dropdown_caret(true)
            .dropdown_menu(move |menu, _, _| {
                languages
                    .iter()
                    .fold(menu.scrollable(true).max_h(px(320.)), |menu, language| {
                        let code = language.code.clone();
                        let entity = entity.clone();
                        menu.item(
                            PopupMenuItem::new(language.display_name.clone())
                                .checked(code == current)
                                .on_click(move |_, _, cx| {
                                    entity.update(cx, |state, cx| {
                                        state.edit_prefs(cx, |prefs| {
                                            prefs.language = Some(code.clone())
                                        })
                                    })
                                }),
                        )
                    })
            });
        let saved_url = self
            .synced
            .as_ref()
            .map(|s| s.management_url.clone())
            .unwrap_or_default();
        let entered = self.server.url.read(cx).value();
        let dirty = !self.server.cloud && !entered.is_empty() && *entered != saved_url;
        let can_save = dirty && !self.server.checking();
        column()
            .child(Self::section("settings.general.section.general", cx))
            .child(self.setting(
                "settings.general.language.label",
                "settings.general.language.help",
                None,
                language,
                cx,
            ))
            .child(self.setting(
                "settings.general.theme.label",
                "settings.general.theme.help",
                None,
                theme_choice,
                cx,
            ))
            .when(!locked, |s| {
                s.child(self.flag(
                    Flag::DisableNotifications,
                    true,
                    true,
                    "settings.general.notifications",
                    cx,
                ))
            })
            // Flatpak has no access to the autostart directory.
            .when(!prefs::sandboxed(), |s| {
                s.child(self.local_switch(
                    "settings.general.autostart",
                    self.autostart,
                    true,
                    cx,
                    |this, on, cx| match prefs::set_autostart(on) {
                        Ok(()) => this.autostart = on,
                        Err(err) => this.state.update(cx, |state, cx| {
                            state.show_modal(
                                crate::state::Modal::Error {
                                    title: t("settings.general.autostart.errorTitle"),
                                    message: err.to_string().into(),
                                    command: None,
                                },
                                cx,
                            )
                        }),
                    },
                ))
            })
            .child(Self::section("settings.general.section.connection", cx))
            .when(!locked, |s| {
                s.child(self.flag(
                    Flag::DisableAutoConnect,
                    true,
                    true,
                    "settings.general.connectOnStartup",
                    cx,
                ))
            })
            .child(self.local_switch(
                "settings.general.keepConnectedOnQuit",
                prefs.keep_connected_on_quit,
                true,
                cx,
                |this, on, cx| {
                    this.state.update(cx, |state, cx| {
                        state.edit_prefs(cx, |prefs| prefs.keep_connected_on_quit = on)
                    })
                },
            ))
            .when(!locked, |s| {
                s.child(
                    self.setting(
                        "settings.general.management.label",
                        "settings.general.management.help",
                        self.state
                            .read(cx)
                            .managed(Settings::ManagementUrl)
                            .then(|| t("error.settings_managed_by_mdm")),
                        div(),
                        cx,
                    )
                    .pb_2(),
                )
                .children(self.server_field(ServerOwner::General, cx))
                .when(!self.server.cloud, |s| {
                    s.child(
                        row().mt_2().child(
                            button("save-server", t("common.save"), Kind::Primary, can_save, cx)
                                .when(self.server.checking(), |s| s.child(Spinner::new()))
                                .when(can_save, |s| {
                                    s.on_click(cx.listener(|this, _, _, cx| {
                                        this.check_server(
                                            ServerOwner::General,
                                            cx,
                                            |this, url, cx| {
                                                if let Some(url) = url {
                                                    this.state.update(cx, |state, cx| {
                                                        state.set_management_url(url, cx)
                                                    });
                                                }
                                            },
                                        )
                                    }))
                                }),
                        ),
                    )
                })
            })
    }

    fn network(&self, cx: &mut Context<Self>) -> gpui_kit::Div {
        column()
            .child(Self::section("settings.network.section.connectivity", cx))
            .child(self.flag(
                Flag::NetworkMonitor,
                false,
                true,
                "settings.network.monitor",
                cx,
            ))
            .child(Self::section("settings.network.section.routingDns", cx))
            .child(self.flag(Flag::DisableDns, true, true, "settings.network.dns", cx))
            .child(self.flag(
                Flag::DisableClientRoutes,
                true,
                true,
                "settings.network.clientRoutes",
                cx,
            ))
            .child(self.flag(
                Flag::DisableServerRoutes,
                true,
                true,
                "settings.network.serverRoutes",
                cx,
            ))
            .child(self.flag(Flag::DisableIpv6, true, true, "settings.network.ipv6", cx))
    }

    fn is_on(&self, flag: Flag, cx: &App) -> bool {
        self.state
            .read(cx)
            .config
            .as_ref()
            .is_some_and(|config| Settings::on(config).contains(flag.into()))
    }

    fn security(&self, cx: &mut Context<Self>) -> gpui_kit::Div {
        let mlkem = self.is_on(Flag::MlKem, cx);
        let rosenpass = self.is_on(Flag::Rosenpass, cx);
        let p = Palette::of(cx);
        let hint = |key: &str| div().text_xs().text_color(p.muted()).child(t(key));
        column()
            .child(Self::section("settings.security.section.firewall", cx))
            .child(self.flag(
                Flag::BlockInbound,
                false,
                true,
                "settings.security.blockInbound",
                cx,
            ))
            .child(self.flag(
                Flag::BlockLan,
                false,
                true,
                "settings.security.blockLan",
                cx,
            ))
            .child(Self::section("settings.security.section.encryption", cx))
            .child(self.flag(
                Flag::MlKem,
                false,
                !rosenpass,
                "settings.security.mlkem",
                cx,
            ))
            .child(self.flag(
                Flag::MlKemStrict,
                false,
                mlkem,
                "settings.security.mlkemStrict",
                cx,
            ))
            .child(self.flag(
                Flag::Rosenpass,
                false,
                !mlkem,
                "settings.security.rosenpass",
                cx,
            ))
            .child(hint("settings.security.rosenpass.mlkemExclusive"))
            .child(hint("settings.security.rosenpass.deprecated"))
            .child(self.flag(
                Flag::RosenpassPermissive,
                false,
                rosenpass,
                "settings.security.rosenpassPermissive",
                cx,
            ))
    }

    /// The servers are left to the command line, as only root may enable them.
    fn remote_access(&self, cx: &mut Context<Self>) -> gpui_kit::Div {
        let p = Palette::of(cx);
        let text = |key: &str| div().text_sm().text_color(p.muted()).child(t(key));
        let command = |id: &'static str, key: &str, command: &'static str| {
            column()
                .id(id)
                .gap_1()
                .child(div().text_sm().text_color(p.title()).child(t(key)))
                .child(modals::command_box(&command.into(), cx))
        };
        let docs = |id: &'static str, url: &'static str| {
            row().child(
                button(
                    id,
                    t("settings.remoteAccess.docs"),
                    Kind::Secondary,
                    true,
                    cx,
                )
                .on_click(move |_, _, cx| cx.open_url(url)),
            )
        };
        column()
            .gap_3()
            .child(text("settings.remoteAccess.intro").pt_4())
            .child(Self::section("settings.remoteAccess.ssh.title", cx))
            .child(command(
                "ssh-connect",
                "settings.remoteAccess.ssh.connect",
                "netbird ssh user@peer",
            ))
            .child(command(
                "ssh-enable",
                "settings.remoteAccess.ssh.enable",
                "sudo netbird down && sudo netbird up --allow-server-ssh",
            ))
            .child(command(
                "ssh-disable",
                "settings.remoteAccess.ssh.disable",
                "netbird down && netbird up --allow-server-ssh=false",
            ))
            .child(text("settings.remoteAccess.ssh.note"))
            .child(docs("ssh-docs", "https://docs.netbird.io/manage/peers/ssh"))
            .child(Self::section("settings.remoteAccess.vnc.title", cx))
            .child(command(
                "vnc-enable",
                "settings.remoteAccess.vnc.enable",
                "sudo netbird down && sudo netbird up --allow-server-vnc",
            ))
            .child(command(
                "vnc-disable",
                "settings.remoteAccess.vnc.disable",
                "netbird down && netbird up --allow-server-vnc=false",
            ))
            .child(text("settings.remoteAccess.vnc.note"))
            .child(docs("vnc-docs", "https://docs.netbird.io/manage/peers/vnc"))
    }

    fn advanced(&self, cx: &mut Context<Self>) -> gpui_kit::Div {
        let p = Palette::of(cx);
        let state = self.state.read(cx);
        let managed = |setting: Settings| state.managed(setting);
        let interface = self.interface.read(cx).value().trim().to_string();
        let port = parse_in(&self.port.read(cx).value(), 0..=65535);
        let mtu = parse_in(&self.mtu.read(cx).value(), MTU_RANGE);
        let psk = self.psk.read(cx).value().to_string();
        let interface_ok = model::valid_interface_name(&interface);
        let dirty = self.synced.as_ref().is_some_and(|s| {
            interface != s.interface || port != Some(s.port) || mtu != Some(s.mtu) || psk != s.psk
        });
        let can_save = dirty && interface_ok && port.is_some() && mtu.is_some();
        let range = |key: &str, min: i64, max: i64| {
            tf(key, &[("min", &min.to_string()), ("max", &max.to_string())])
        };
        let field = |label: &str,
                     input: &Entity<InputState>,
                     managed: bool,
                     error: Option<SharedString>,
                     help: Option<&str>| {
            column()
                .gap_1()
                .flex_1()
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(p.title())
                        .child(t(label)),
                )
                .child(
                    Input::new(input)
                        .disabled(managed)
                        .when(label.contains(".psk."), |s| s.mask_toggle()),
                )
                .when_some(help, |s, help| {
                    s.child(div().text_xs().text_color(p.muted()).child(t(help)))
                })
                .when_some(error, |s, error| s.child(Self::field_error(error, cx)))
        };
        column()
            .child(Self::section("settings.advanced.section.interface", cx))
            .child(
                row()
                    .items_start()
                    .gap_4()
                    .py_3()
                    .child(field(
                        "settings.advanced.interfaceName.label",
                        &self.interface,
                        managed(Settings::InterfaceName),
                        (!interface_ok).then(|| t("settings.advanced.interfaceName.error")),
                        None,
                    ))
                    .child(field(
                        "settings.advanced.port.label",
                        &self.port,
                        managed(Settings::WireguardPort),
                        port.is_none()
                            .then(|| range("settings.advanced.port.error", 0, 65535)),
                        Some("settings.advanced.port.help"),
                    ))
                    .child(field(
                        "settings.advanced.mtu.label",
                        &self.mtu,
                        managed(Settings::Mtu),
                        mtu.is_none().then(|| {
                            range(
                                "settings.advanced.mtu.error",
                                *MTU_RANGE.start(),
                                *MTU_RANGE.end(),
                            )
                        }),
                        None,
                    )),
            )
            .child(Self::section("settings.advanced.section.security", cx))
            .child(
                field(
                    "settings.advanced.psk.label",
                    &self.psk,
                    managed(Settings::PreSharedKey),
                    None,
                    Some("settings.advanced.psk.help"),
                )
                .flex_none()
                .py_3(),
            )
            .child(
                row().pt_3().child(
                    button(
                        "save-advanced",
                        t("common.saveChanges"),
                        Kind::Primary,
                        can_save,
                        cx,
                    )
                    .when(can_save, |s| {
                        s.on_click(cx.listener(move |this, _, _, cx| {
                            let (Some(port), Some(mtu)) = (port, mtu) else {
                                return;
                            };
                            let (interface, psk) = (interface.clone(), psk.clone());
                            this.state.update(cx, |state, cx| {
                                state.edit_config(cx, |config, request| {
                                    if config.interface_name != interface {
                                        config.interface_name = interface.clone();
                                        request.interface_name = Some(interface);
                                    }
                                    if config.wireguard_port != port {
                                        config.wireguard_port = port;
                                        request.wireguard_port = Some(port);
                                    }
                                    if config.mtu != mtu {
                                        config.mtu = mtu;
                                        request.mtu = Some(mtu);
                                    }
                                    if config.pre_shared_key != psk && psk != PSK_MASK {
                                        config.pre_shared_key = psk.clone();
                                        request.optional_pre_shared_key = Some(psk);
                                    }
                                });
                                state.flush_config(cx);
                            });
                        }))
                    }),
                ),
            )
    }

    // ---- Profiles ---------------------------------------------------------

    fn open_profile_dialog(
        &mut self,
        profile: Option<&Profile>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let placeholder = t("profile.dialog.placeholder");
        let current = profile.map(|p| p.raw_name.clone()).unwrap_or_default();
        let name = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(placeholder)
                .default_value(current)
        });
        name.update(cx, |input, cx| input.focus(window, cx));
        let subscription = cx.subscribe(&name, |this, _, event: &InputEvent, cx| {
            match event {
                InputEvent::PressEnter { .. } => this.submit_profile(cx),
                InputEvent::Change => {
                    if let Some(dialog) = &mut this.dialog {
                        dialog.name_missing = false;
                    }
                }
                _ => {}
            }
            cx.notify();
        });
        self.dialog = Some(ProfileDialog {
            editing: profile.map(|p| p.id.clone()),
            name,
            server: ServerField::new(window, cx),
            name_missing: false,
            _subscription: subscription,
        });
        cx.notify();
    }

    fn submit_profile(&mut self, cx: &mut Context<Self>) {
        let Some(dialog) = &mut self.dialog else {
            return;
        };
        let name = dialog.name.read(cx).value().trim().to_string();
        if name.is_empty() {
            dialog.name_missing = true;
            return cx.notify();
        }
        if let Some(id) = dialog.editing.clone() {
            self.dialog = None;
            self.state
                .update(cx, |state, cx| state.rename_profile(id, name, cx));
            return cx.notify();
        }
        self.check_server(ServerOwner::ProfileDialog, cx, move |this, url, cx| {
            this.dialog = None;
            this.state
                .update(cx, |state, cx| state.add_profile(name, url, cx));
            cx.notify();
        });
    }

    fn profile_dialog(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = Palette::of(cx);
        let dialog = self.dialog.as_ref()?;
        let creating = dialog.editing.is_none();
        let (title, submit) = if creating {
            ("profile.dialog.title", "profile.dialog.submit")
        } else {
            ("profile.edit.title", "profile.edit.submit")
        };
        let checking = dialog.server.checking();
        let server = self.server_field(ServerOwner::ProfileDialog, cx);
        let body = column()
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(p.title())
                    .child(t(title)),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(p.muted())
                    .child(t("profile.dialog.description")),
            )
            .child(Input::new(&dialog.name))
            .when(dialog.name_missing, |s| {
                s.child(Self::field_error(t("profile.dialog.required"), cx))
            })
            .when(creating, |s| {
                s.child(
                    div()
                        .text_sm()
                        .text_color(p.muted())
                        .child(t("profile.dialog.managementHelp")),
                )
                .children(server)
            })
            .child(
                row()
                    .justify_end()
                    .gap_2()
                    .child(
                        button(
                            "cancel-profile",
                            t("common.cancel"),
                            Kind::Secondary,
                            true,
                            cx,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.dialog = None;
                            cx.notify();
                        })),
                    )
                    .child(
                        button("submit-profile", t(submit), Kind::Primary, !checking, cx)
                            .when(checking, |s| s.child(Spinner::new()))
                            .when(!checking, |s| {
                                s.on_click(cx.listener(|this, _, _, cx| this.submit_profile(cx)))
                            }),
                    ),
            );
        Some(modals::overlay(400., t(title), cx, body).into_any_element())
    }

    fn profiles(&self, cx: &mut Context<Self>) -> gpui_kit::Div {
        let p = Palette::of(cx);
        let state = self.state.read(cx);
        let foreign = state.active == ActiveProfile::Foreign;
        let active_id = state.active_profile().map(|p| p.id.clone());
        let profiles = state.profiles.clone();
        column()
            .child(Self::section("settings.profiles.section.profiles", cx))
            .child(
                row()
                    .gap_6()
                    .pb_3()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_sm()
                            .text_color(p.muted())
                            .child(t("settings.profiles.intro")),
                    )
                    .child(
                        button(
                            "add-profile",
                            t("settings.profiles.addProfile"),
                            Kind::Primary,
                            true,
                            cx,
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.open_profile_dialog(None, window, cx)
                        })),
                    ),
            )
            .when(foreign, |s| {
                s.child(
                    row()
                        .mb_3()
                        .p_3()
                        .gap_2()
                        .rounded(px(6.))
                        .bg(p.yellow.opacity(0.1))
                        .text_sm()
                        .child(icon("info", 14., p.yellow))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(t("profile.ownedByAnother.hint")),
                        ),
                )
            })
            .child(
                column()
                    .rounded(px(8.))
                    .border_1()
                    .border_color(p.border())
                    .children(profiles.into_iter().enumerate().map(|(index, profile)| {
                        let active = active_id.as_ref() == Some(&profile.id);
                        self.profile_row(index, profile, active, cx)
                    })),
            )
    }

    fn profile_row(
        &self,
        index: usize,
        profile: Profile,
        active: bool,
        cx: &mut Context<Self>,
    ) -> gpui_kit::Div {
        let p = Palette::of(cx);
        let state = self.state.clone();
        let view = cx.entity();
        let subtitle = profile
            .email
            .clone()
            .map_or_else(|| t("profile.dropdown.noEmail"), Into::into);
        let menu_profile = profile.clone();
        row()
            .p_3()
            .gap_3()
            .when(index > 0, |s| s.border_t_1().border_color(p.border()))
            .child(square_icon("circle-user", cx))
            .child(
                column()
                    .flex_1()
                    .min_w_0()
                    .child(
                        row()
                            .gap_2()
                            .child(
                                div()
                                    .truncate()
                                    .text_sm()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(p.title())
                                    .child(profile.name.clone()),
                            )
                            .when(active, |s| {
                                s.child(
                                    div()
                                        .px_2()
                                        .rounded_full()
                                        .bg(p.green.opacity(0.15))
                                        .text_xs()
                                        .text_color(p.green)
                                        .child(t("settings.profiles.active")),
                                )
                            }),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_xs()
                            .text_color(p.muted())
                            .child(subtitle),
                    ),
            )
            .child(
                Button::new(("profile-menu", index))
                    .label("⋮")
                    .accessibility_label(t("profile.selector.moreOptions"))
                    .dropdown_menu(move |menu, _, _| {
                        let profile = menu_profile.clone();
                        let deletable = !active && !profile.is_default();
                        let (id, name) = (profile.id.clone(), profile.name.clone());
                        let ask = |key: &'static str,
                                   confirm: &'static str,
                                   danger: bool,
                                   run: fn(&mut AppState, String, &mut Context<AppState>)| {
                            let (id, name) = (id.clone(), name.clone());
                            let state = state.clone();
                            move |_: &gpui_kit::ClickEvent, _: &mut Window, cx: &mut App| {
                                let id = id.clone();
                                state.update(cx, |state, cx| {
                                    state.confirm(
                                        tf(&format!("{key}.title"), &[("name", &name)]),
                                        t(&format!("{key}.message")),
                                        t(confirm),
                                        danger,
                                        cx,
                                        move |state, cx| run(state, id.clone(), cx),
                                    )
                                })
                            }
                        };
                        let view = view.clone();
                        let edited = profile.clone();
                        menu.item(
                            PopupMenuItem::new(t("profile.selector.switchTo"))
                                .disabled(active)
                                .on_click(ask(
                                    "profile.switch",
                                    "profile.switch.confirm",
                                    false,
                                    |state, id, cx| state.switch_profile(id, false, cx),
                                )),
                        )
                        .item(PopupMenuItem::new(t("profile.selector.edit")).on_click(
                            move |_, window, cx| {
                                view.update(cx, |this, cx| {
                                    this.open_profile_dialog(Some(&edited), window, cx)
                                })
                            },
                        ))
                        .separator()
                        .item(
                            PopupMenuItem::new(t("profile.selector.deregister"))
                                .disabled(profile.email.is_none())
                                .on_click(ask(
                                    "profile.deregister",
                                    "profile.deregister.confirm",
                                    true,
                                    AppState::deregister_profile,
                                )),
                        )
                        .item(
                            PopupMenuItem::new(t("profile.selector.delete"))
                                .disabled(!deletable)
                                .on_click(ask(
                                    "profile.delete",
                                    "common.delete",
                                    true,
                                    AppState::remove_profile,
                                )),
                        )
                    }),
            )
    }

    // ---- About ------------------------------------------------------------

    fn about(&self, cx: &mut Context<Self>) -> gpui_kit::Div {
        let p = Palette::of(cx);
        let version = self.state.read(cx).snapshot.daemon_version.clone();
        let version = if version.is_empty() {
            "—".to_string()
        } else {
            version
        };
        let logo = if p.dark {
            "logos/rondine-full.svg"
        } else {
            "logos/rondine-full-light.svg"
        };
        let links = |group: &'static str, links: &[(&str, &'static str)]| {
            row()
                .gap_4()
                .text_xs()
                .children(links.iter().enumerate().map(|(index, (key, url))| {
                    let url = *url;
                    pressable(div().id((group, index)), cx)
                        .role(Role::Link)
                        .aria_label(t(key))
                        .text_color(p.text())
                        .hover(|s| s.underline())
                        .child(t(key))
                        .on_click(move |_, _, cx| cx.open_url(url))
                }))
        };
        column()
            .h(px(520.))
            .items_center()
            .justify_center()
            .gap_4()
            .child(img(logo).h(px(28.)))
            .child(
                column()
                    .items_center()
                    .text_sm()
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(p.title())
                            .child(concat!("Rondine v", env!("CARGO_PKG_VERSION"))),
                    )
                    .child(
                        div()
                            .text_color(p.muted())
                            .child(tf("settings.about.client", &[("version", &version)])),
                    )
                    .child(
                        div()
                            .mt_3()
                            .text_xs()
                            .text_color(p.muted())
                            .child(t("settings.about.unofficial")),
                    ),
            )
            .child(links(
                "community",
                &[
                    (
                        "settings.about.community.github",
                        "https://github.com/netbirdio/netbird",
                    ),
                    (
                        "settings.about.community.discord",
                        "https://docs.netbird.io/discord-url",
                    ),
                    ("settings.about.community.forum", "https://forum.netbird.io"),
                    (
                        "settings.about.community.documentation",
                        "https://docs.netbird.io",
                    ),
                ],
            ))
            .child(links(
                "legal",
                &[
                    ("settings.about.links.imprint", "https://netbird.io/imprint"),
                    ("settings.about.links.privacy", "https://netbird.io/privacy"),
                    ("settings.about.links.terms", "https://netbird.io/terms"),
                ],
            ))
    }

    fn navigation(&self, tab: Tab, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::of(cx);
        let visible: Vec<_> = TABS
            .iter()
            .filter(|(tab, ..)| self.state.read(cx).tab_visible(*tab))
            .collect();
        column()
            .id("navigation")
            .role(Role::TabList)
            .aria_label(t("settings.nav.label"))
            .flex_none()
            .w(px(208.))
            .h_full()
            .p_3()
            .gap_1()
            .border_r_1()
            .border_color(p.border())
            .children(visible.into_iter().enumerate().map(|(index, entry)| {
                let (target, name, key) = *entry;
                let selected = target == tab;
                pressable(row().id(("tab", index)), cx)
                    .role(Role::Tab)
                    .aria_label(t(key))
                    .aria_selected(selected)
                    .h(px(36.))
                    .px_3()
                    .gap_3()
                    .rounded(px(6.))
                    .text_sm()
                    .text_color(if selected { p.title() } else { p.muted() })
                    .when(selected, |s| s.bg(p.gray(920)))
                    .hover(move |s| s.bg(p.hover()))
                    .child(icon(
                        name,
                        16.,
                        if selected { p.accent } else { p.gray(400) },
                    ))
                    .child(t(key))
                    .on_click(cx.listener(move |this, _, _, cx| this.show_tab(target, cx)))
            }))
    }
}

impl Render for SettingsWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::of(cx);
        let state = self.state.read(cx);
        // An administrator can hide a tab while it is open.
        let tab = if state.tab_visible(self.tab) {
            self.tab
        } else {
            Tab::General
        };
        let content = match tab {
            Tab::General => self.general(cx),
            Tab::Network => self.network(cx),
            Tab::Security => self.security(cx),
            Tab::Profiles => self.profiles(cx),
            Tab::RemoteAccess => self.remote_access(cx),
            Tab::Advanced => self.advanced(cx),
            Tab::About => self.about(cx),
        };
        let body = row()
            .relative()
            .flex_1()
            .min_h_0()
            .items_stretch()
            .child(self.navigation(tab, cx))
            .child(
                column().flex_1().min_w_0().h_full().child(
                    div()
                        // One scroll position per tab.
                        .id(("content", tab as usize))
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .px_6()
                        .pt_2()
                        .pb_6()
                        .child(content),
                ),
            )
            .children(self.profile_dialog(cx))
            .children(modals::layer(&self.state, true, cx));
        column()
            .size_full()
            .track_focus(&self.focus)
            .key_context("Rondine")
            .on_key_down(cx.listener(Self::on_key))
            .bg(p.background())
            .text_color(p.text())
            .when(
                matches!(window.window_decorations(), Decorations::Client { .. }),
                |s| s.child(TitleBar::new().child(t("tray.menu.settings"))),
            )
            .child(body)
    }
}
