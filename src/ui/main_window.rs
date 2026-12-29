//! The connection window, with an optional panel listing peers and resources.

use gpui_kit::{
    AnyElement, App, AppContext as _, ClickEvent, Context, Decorations, Entity, FocusHandle,
    FontWeight, Hsla, InteractiveElement as _, IntoElement, KeyDownEvent, MouseButton,
    ParentElement as _, Pixels, Render, Role, SharedString, Size, StatefulInteractiveElement as _,
    Styled as _, Subscription, Window,
    component::{
        TitleBar,
        clipboard::Clipboard,
        input::{Input, InputEvent, InputState},
        spinner::Spinner,
    },
    div, img,
    prelude::FluentBuilder as _,
    px, size, uniform_list,
};

use super::{modals, widgets::*};
use crate::{
    i18n::{t, tf},
    model::{self, ActiveProfile, Features, Flag, NetworkFilter, PeerFilter, PeerStatus, Status},
    proto,
    state::{AppEvent, AppState, Tab},
    theme::{MONO, Palette},
};

const HEIGHT: f32 = 660.;
const NARROW: f32 = 380.;
const WIDE: f32 = 900.;

pub fn window_size(advanced: bool) -> Size<Pixels> {
    size(px(if advanced { WIDE } else { NARROW }), px(HEIGHT))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Menu {
    Profiles,
    More,
    ExitNodes,
    Addresses,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Panel {
    Peers,
    Resources,
}

pub struct MainWindow {
    state: Entity<AppState>,
    menu: Option<Menu>,
    panel: Panel,
    peer_filter: PeerFilter,
    network_filter: NetworkFilter,
    peer_search: Entity<InputState>,
    network_search: Entity<InputState>,
    /// Public key of the peer whose details are open.
    detail: Option<String>,
    advanced: bool,
    focus: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl MainWindow {
    pub fn new(state: Entity<AppState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = |key: &str, window: &mut Window, cx: &mut Context<Self>| {
            let placeholder = t(key);
            cx.new(|cx| InputState::new(window, cx).placeholder(placeholder))
        };
        let peer_search = search("peers.search.placeholder", window, cx);
        let network_search = search("networks.search.placeholder", window, cx);
        let redraw = |_: &mut Self,
                      _: Entity<InputState>,
                      _: &InputEvent,
                      cx: &mut Context<Self>| { cx.notify() };
        let subscriptions = vec![
            cx.observe_in(&state, window, |this, state, window, cx| {
                let advanced = state.read(cx).advanced_view();
                if this.advanced != advanced {
                    this.advanced = advanced;
                    window.resize(window_size(advanced));
                }
                cx.notify();
            }),
            cx.subscribe(&peer_search, redraw),
            cx.subscribe(&network_search, redraw),
            cx.observe_window_appearance(window, |this, _, cx| {
                let theme = this.state.read(cx).prefs.theme;
                crate::theme::apply(theme, cx);
            }),
        ];
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        Self {
            advanced: state.read(cx).advanced_view(),
            state,
            menu: None,
            panel: Panel::Peers,
            peer_filter: PeerFilter::All,
            network_filter: NetworkFilter::All,
            peer_search,
            network_search,
            detail: None,
            focus,
            _subscriptions: subscriptions,
        }
    }

    fn open_menu(
        &self,
        menu: Menu,
        cx: &mut Context<Self>,
    ) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
        cx.listener(move |this, _, _, cx| {
            this.menu = (this.menu != Some(menu)).then_some(menu);
            cx.notify();
        })
    }

    /// A click handler for menu items: closes the menu, then acts on the state.
    fn pick(
        &self,
        cx: &mut Context<Self>,
        action: impl Fn(&mut AppState, &mut Context<AppState>) + 'static,
    ) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
        cx.listener(move |this, _, _, cx| {
            this.menu = None;
            this.state.update(cx, |state, cx| action(state, cx));
            cx.notify();
        })
    }

    fn on_key(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        if event.keystroke.key != "escape" {
            return;
        }
        let state = self.state.read(cx);
        if state.approval.is_some() {
            self.state
                .update(cx, |state, cx| state.respond_approval(false, false, cx));
        } else if state.modal(false).is_some() {
            self.state.update(cx, |state, cx| state.dismiss_modal(cx));
        } else if self.menu.take().is_none() {
            self.detail = None;
        }
        cx.notify();
    }

    // ---- Connection column ------------------------------------------------

    fn header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::of(cx);
        let state = self.state.read(cx);
        let name = match &state.active {
            ActiveProfile::Own(profile) => profile.name.clone().into(),
            ActiveProfile::Foreign => t("profile.ownedByAnother.name"),
            ActiveProfile::Unknown if state.status == Status::Unknown => {
                t("profile.selector.loading")
            }
            ActiveProfile::Unknown => t("profile.selector.noProfile"),
        };
        let selectable = !state.features.contains(Features::NO_PROFILES) && !state.status.offline();
        let profiles = row()
            .id("profiles")
            .h(px(32.))
            .max_w(px(220.))
            .px_3()
            .gap_2()
            .rounded(px(6.))
            .text_sm()
            .font_weight(FontWeight::MEDIUM)
            .text_color(p.text())
            .child(icon("circle-user", 16., p.gray(300)))
            .child(div().min_w_0().truncate().child(name));
        let profiles = if selectable {
            pressable(profiles, cx)
                .role(Role::Button)
                .aria_label(t("header.profile.switch"))
                .hover(move |s| s.bg(p.hover()))
                .child(icon("chevron-down", 14., p.gray(400)))
                .on_click(self.open_menu(Menu::Profiles, cx))
        } else {
            profiles
        };
        row()
            .absolute()
            .top_3()
            .left_0()
            .w(px(NARROW))
            .h(px(48.))
            .justify_center()
            .child(profiles)
            .child(
                div().absolute().right_3().child(
                    icon_button("more", "ellipsis-vertical", t("header.menu.open"), cx)
                        .on_click(self.open_menu(Menu::More, cx)),
                ),
            )
    }

    fn connection(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::of(cx);
        let state = self.state.read(cx);
        let toggle = state.toggle_state();
        let logo = if p.dark {
            "logos/rondine-full.svg"
        } else {
            "logos/rondine-full-light.svg"
        };
        let local = state.local_peer().filter(|_| state.connected()).cloned();
        let entity = self.state.clone();
        column()
            .absolute()
            .top(px(150.))
            .left_0()
            .w(px(NARROW))
            .items_center()
            .child(img(logo).h(px(28.)))
            .child(
                switch(
                    "connection",
                    t("connect.toggle.label"),
                    toggle.on,
                    toggle.enabled,
                    36.,
                    cx,
                    move |_, _, cx| entity.update(cx, |state, cx| state.toggle(cx)),
                )
                .mt(px(36.)),
            )
            .child(
                row()
                    .mt_4()
                    .gap_2()
                    .text_color(p.text())
                    .font_weight(FontWeight::MEDIUM)
                    .when(toggle.busy, |s| s.child(Spinner::new()))
                    .child(t(toggle.label)),
            )
            .when_some(local, |s, local| {
                let ip = model::bare_ip(&local.ip).to_string();
                let line = |id: &'static str, text: String| {
                    row()
                        .gap_1()
                        .max_w(px(320.))
                        .font_family(MONO)
                        .text_xs()
                        .text_color(p.muted())
                        .child(div().min_w_0().truncate().child(text.clone()))
                        .child(Clipboard::new(id).value(text))
                };
                s.child(line("copy-name", local.fqdn.clone()).mt_2()).child(
                    if local.ipv6.is_empty() {
                        line("copy-ip", ip)
                    } else {
                        row().child(
                            pressable(row().id("addresses"), cx)
                                .role(Role::Button)
                                .aria_label(t("connect.localIp.label"))
                                .gap_1()
                                .px_2()
                                .py_1()
                                .rounded(px(5.))
                                .font_family(MONO)
                                .text_xs()
                                .text_color(p.muted())
                                .hover(move |s| s.bg(p.hover()))
                                .child(ip)
                                .child(icon("chevron-down", 12., p.muted()))
                                .on_click(self.open_menu(Menu::Addresses, cx)),
                        )
                    },
                )
            })
    }

    fn exit_node_card(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let p = Palette::of(cx);
        let state = self.state.read(cx);
        if !state.connected() || state.features.contains(Features::NO_NETWORKS) {
            return None;
        }
        let nodes = state.exit_nodes();
        let active = nodes.iter().find(|n| n.selected).map(|n| n.id.clone());
        let locked = state.client_routes_disabled();
        let enabled = !locked && !nodes.is_empty();
        let subtitle: SharedString = if locked {
            t("exitNodes.card.statusClientRoutesDisabled")
        } else if nodes.is_empty() {
            t("exitNodes.empty.title")
        } else {
            active
                .clone()
                .map_or_else(|| t("exitNodes.none"), Into::into)
        };
        let card = row()
            .id("exit-node")
            .absolute()
            .bottom(px(20.))
            .left(px(20.))
            .w(px(NARROW - 40.))
            .p_3()
            .gap_3()
            .rounded(px(10.))
            .bg(p.panel())
            .border_1()
            .border_color(p.border())
            .child(square_icon("waypoints", cx))
            .child(
                column()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(p.title())
                            .child(t("exitNodes.card.title")),
                    )
                    .child(
                        div()
                            .text_xs()
                            .truncate()
                            .text_color(if active.is_some() && !locked {
                                p.green
                            } else {
                                p.muted()
                            })
                            .child(subtitle),
                    ),
            );
        Some(if enabled {
            pressable(card, cx)
                .role(Role::Button)
                .aria_label(t("exitNodes.dropdown.trigger"))
                .hover(move |s| s.bg(p.hover()))
                .child(icon("chevrons-up-down", 16., p.gray(400)))
                .on_click(self.open_menu(Menu::ExitNodes, cx))
        } else {
            card
        })
    }

    fn menu_layer(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let menu = self.menu?;
        let state = self.state.read(cx);
        let content = match menu {
            Menu::Profiles => {
                let active = state.active_profile().map(|p| p.id.clone());
                let profiles = state.profiles.clone();
                let muted = Palette::of(cx).muted();
                menu_panel("profile-menu", 260., cx)
                    .top(px(56.))
                    .left(px((NARROW - 260.) / 2.))
                    .children(profiles.into_iter().enumerate().map(|(index, profile)| {
                        let checked = active.as_ref() == Some(&profile.id);
                        let id = profile.id.clone();
                        menu_item(
                            ("profile", index),
                            Some("circle-user"),
                            profile.name.clone(),
                            checked,
                            cx,
                        )
                        .when_some(profile.email, |s, email| {
                            s.child(
                                div()
                                    .max_w(px(120.))
                                    .truncate()
                                    .text_xs()
                                    .text_color(muted)
                                    .child(email),
                            )
                        })
                        .on_click(self.pick(cx, move |state, cx| {
                            state.switch_profile(id.clone(), true, cx)
                        }))
                    }))
                    .child(menu_separator(cx))
                    .child(
                        menu_item(
                            "manage",
                            Some("settings-2"),
                            t("profile.dropdown.manageProfiles"),
                            false,
                            cx,
                        )
                        .on_click(
                            self.pick(cx, |_, cx| cx.emit(AppEvent::ShowSettings(Tab::Profiles))),
                        ),
                    )
            }
            Menu::More => {
                let advanced = self.advanced;
                let allowed = !state.features.contains(Features::NO_ADVANCED_VIEW);
                let view = |id: &'static str,
                            name: &'static str,
                            label: &'static str,
                            value: bool,
                            cx: &mut Context<Self>| {
                    menu_item(id, Some(name), t(label), advanced == value, cx).on_click(self.pick(
                        cx,
                        move |state, cx| {
                            state.edit_prefs(cx, |prefs| prefs.advanced_view = value);
                        },
                    ))
                };
                menu_panel("more-menu", 210., cx)
                    .top(px(56.))
                    .left(px(NARROW - 210. - 12.))
                    .child(
                        menu_item(
                            "settings",
                            Some("settings"),
                            t("header.menu.settings"),
                            false,
                            cx,
                        )
                        .on_click(
                            self.pick(cx, |_, cx| cx.emit(AppEvent::ShowSettings(Tab::General))),
                        ),
                    )
                    .when(allowed, |s| {
                        s.child(menu_separator(cx))
                            .child(view(
                                "default-view",
                                "rectangle-vertical",
                                "header.menu.defaultView",
                                false,
                                cx,
                            ))
                            .child(view(
                                "advanced-view",
                                "panels-right-bottom",
                                "header.menu.advancedView",
                                true,
                                cx,
                            ))
                    })
            }
            Menu::ExitNodes => {
                let nodes = state.exit_nodes();
                let none = !nodes.iter().any(|n| n.selected);
                menu_panel("exit-node-menu", NARROW - 40., cx)
                    .bottom(px(92.))
                    .left(px(20.))
                    .child(
                        menu_item("none", None, t("exitNodes.dropdown.noneTitle"), none, cx)
                            .on_click(self.pick(cx, |state, cx| state.select_exit_node(None, cx))),
                    )
                    .children(nodes.into_iter().enumerate().map(|(index, node)| {
                        let id = node.id.clone();
                        menu_item(("node", index), None, node.id, node.selected, cx).on_click(
                            self.pick(cx, move |state, cx| {
                                state.select_exit_node(Some(id.clone()), cx)
                            }),
                        )
                    }))
            }
            Menu::Addresses => {
                let local = state.local_peer().cloned().unwrap_or_default();
                menu_panel("address-menu", 320., cx)
                    .top(px(345.))
                    .left(px((NARROW - 320.) / 2.))
                    .children([local.ip, local.ipv6].into_iter().enumerate().map(
                        |(index, address)| {
                            let address = model::bare_ip(&address).to_string();
                            row()
                                .px_2()
                                .justify_between()
                                .font_family(MONO)
                                .text_xs()
                                .child(address.clone())
                                .child(Clipboard::new(("address", index)).value(address))
                        },
                    ))
            }
        };
        Some(
            div()
                .id("menu-backdrop")
                .absolute()
                .inset_0()
                .occlude()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        this.menu = None;
                        cx.notify();
                    }),
                )
                .child(content.on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())),
        )
    }

    // ---- Details panel ----------------------------------------------------

    fn tabs(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::of(cx);
        let state = self.state.read(cx);
        let connected = state.connected();
        let online = state
            .peers()
            .iter()
            .filter(|peer| model::peer_status(peer) != PeerStatus::Offline)
            .count();
        let networks = model::filter_networks(&state.networks(), NetworkFilter::All, "");
        let active = networks.iter().filter(|n| n.selected).count();
        // Upstream counts tunnels here, which reads "0 connected" whenever lazy
        // connections let every peer sleep.
        let peers_label = SharedString::from(format!(
            "{}: {online} / {}",
            t("peers.filter.online"),
            state.peers().len()
        ));
        let resources_label = tf(
            "nav.resources.description",
            &[
                ("active", &active.to_string()),
                ("total", &networks.len().to_string()),
            ],
        );
        let tab = |id: &'static str,
                   panel: Panel,
                   name: &str,
                   title: SharedString,
                   subtitle: SharedString,
                   cx: &mut Context<Self>| {
            let selected = self.panel == panel;
            pressable(row().id(id), cx)
                .role(Role::Tab)
                .aria_label(title.clone())
                .aria_selected(selected)
                .flex_1()
                .px_4()
                .py_3()
                .gap_3()
                .border_b_2()
                .border_color(if selected { p.accent } else { p.border() })
                .hover(move |s| s.bg(p.hover()))
                .child(icon(
                    name,
                    18.,
                    if selected { p.accent } else { p.gray(400) },
                ))
                .child(
                    column()
                        .min_w_0()
                        .child(
                            div()
                                .text_sm()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(if selected { p.title() } else { p.muted() })
                                .child(title),
                        )
                        .when(connected, |s| {
                            s.child(
                                div()
                                    .text_xs()
                                    .truncate()
                                    .text_color(p.muted())
                                    .child(subtitle),
                            )
                        }),
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.panel = panel;
                    this.detail = None;
                    cx.notify();
                }))
        };
        let networks_hidden = state.features.contains(Features::NO_NETWORKS);
        row()
            .id("tabs")
            .flex_none()
            .role(Role::TabList)
            .child(tab(
                "tab-peers",
                Panel::Peers,
                "monitor-smartphone",
                t("nav.peers.title"),
                peers_label,
                cx,
            ))
            .when(!networks_hidden, |s| {
                s.child(tab(
                    "tab-resources",
                    Panel::Resources,
                    "layers",
                    t("nav.resources.title"),
                    resources_label,
                    cx,
                ))
            })
    }

    fn search_bar(&self, input: &Entity<InputState>, filter: impl IntoElement) -> gpui_kit::Div {
        row()
            .flex_none()
            .p_3()
            .gap_2()
            .child(div().flex_1().child(Input::new(input).cleanable(true)))
            .child(filter)
    }

    fn peers(&self, cx: &mut Context<Self>) -> AnyElement {
        let query = self.peer_search.read(cx).value();
        let state = self.state.read(cx);
        let total = state.peers().len();
        let peers = model::filter_peers(state.peers(), self.peer_filter, &query);
        let view = cx.entity();
        let filter = segmented(
            "peer-filter",
            &[
                (PeerFilter::All, t("peers.filter.all")),
                (PeerFilter::Online, t("peers.filter.online")),
                (PeerFilter::Offline, t("peers.filter.offline")),
            ],
            self.peer_filter,
            true,
            cx,
            move |value, _, cx| {
                view.update(cx, |this, cx| {
                    this.peer_filter = value;
                    cx.notify();
                })
            },
        );
        let list = if total == 0 {
            empty_state(
                "monitor-smartphone",
                t("peers.empty.title"),
                t("peers.empty.description"),
                cx,
            )
            .into_any_element()
        } else if peers.is_empty() {
            no_results(cx)
        } else {
            let count = peers.len();
            uniform_list(
                "peers",
                count,
                cx.processor(move |_, range: std::ops::Range<usize>, _, cx| {
                    range
                        .map(|index| peer_row(&peers[index], index, cx))
                        .collect::<Vec<_>>()
                }),
            )
            .size_full()
            .into_any_element()
        };
        column()
            .size_full()
            .child(self.search_bar(&self.peer_search, filter))
            .child(div().flex_1().min_h_0().child(list))
            .into_any_element()
    }

    fn resources(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = Palette::of(cx);
        let query = self.network_search.read(cx).value();
        let state = self.state.read(cx);
        let all = state.networks();
        let locked = state.client_routes_disabled();
        let configured_off = state
            .config
            .as_ref()
            .is_some_and(|c| c.disable_client_routes);
        // The configuration can already differ from what the connection runs with.
        let notice = match (locked, configured_off) {
            (true, true) if state.managed(Flag::DisableClientRoutes) => {
                Some("networks.clientRoutesDisabled.managed")
            }
            (true, true) => Some("networks.clientRoutesDisabled.message"),
            (true, false) => Some("networks.clientRoutesDisabled.enablePending"),
            (false, true) => Some("networks.clientRoutesDisabled.disablePending"),
            (false, false) => None,
        };
        let any = all.iter().any(|n| !model::is_exit_node(n));
        let networks = model::filter_networks(&all, self.network_filter, &query);
        let view = cx.entity();
        let filter = segmented(
            "network-filter",
            &[
                (NetworkFilter::All, t("networks.filter.all")),
                (NetworkFilter::Active, t("networks.filter.active")),
                (NetworkFilter::Overlapping, t("networks.filter.overlapping")),
            ],
            self.network_filter,
            true,
            cx,
            move |value, _, cx| {
                view.update(cx, |this, cx| {
                    this.network_filter = value;
                    cx.notify();
                })
            },
        );
        let selected = networks.iter().filter(|n| n.selected).count();
        let count = networks.len();
        let ids: Vec<String> = networks.iter().map(|n| n.id.clone()).collect();
        let enable = selected < count;
        let list = if !any {
            empty_state(
                "layers",
                t("networks.empty.title"),
                t("networks.empty.description"),
                cx,
            )
            .into_any_element()
        } else if networks.is_empty() {
            no_results(cx)
        } else {
            uniform_list(
                "networks",
                count,
                cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                    range
                        .map(|index| network_row(&this.state, &networks[index], index, locked, cx))
                        .collect::<Vec<_>>()
                }),
            )
            .size_full()
            .into_any_element()
        };
        let state = self.state.clone();
        column()
            .size_full()
            .child(self.search_bar(&self.network_search, filter))
            .when_some(notice, |s, key| {
                s.child(
                    row()
                        .flex_none()
                        .mx_3()
                        .mb_2()
                        .p_2()
                        .gap_2()
                        .rounded(px(6.))
                        .bg(p.yellow.opacity(0.1))
                        .text_xs()
                        .text_color(p.text())
                        .child(icon("info", 14., p.yellow))
                        .child(div().flex_1().min_w_0().child(t(key))),
                )
            })
            .child(div().flex_1().min_h_0().child(list))
            .when(count > 0, |s| {
                s.child(
                    row()
                        .flex_none()
                        .px_4()
                        .py_2()
                        .justify_between()
                        .border_t_1()
                        .border_color(p.border())
                        .text_xs()
                        .text_color(p.muted())
                        .child(tf(
                            "networks.bulk.selectionCount",
                            &[
                                ("selected", &selected.to_string()),
                                ("total", &count.to_string()),
                            ],
                        ))
                        .child(
                            button(
                                "bulk",
                                t(if enable {
                                    "networks.bulk.enableAll"
                                } else {
                                    "networks.bulk.disableAll"
                                }),
                                Kind::Secondary,
                                !locked,
                                cx,
                            )
                            .h(px(28.))
                            .when(!locked, |s| {
                                s.on_click(move |_, _, cx| {
                                    let ids = ids.clone();
                                    state.update(cx, |s, cx| s.select_networks(ids, enable, cx));
                                })
                            }),
                        ),
                )
            })
            .into_any_element()
    }

    fn peer_details(&self, peer: &proto::PeerState, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::of(cx);
        let now = model::unix_now();
        let status = model::peer_status(peer);
        let connected = status == PeerStatus::Connected;
        let mut rows: Vec<(&str, &'static str, SharedString, bool)> = Vec::new();
        let mut add = |name, key, value: SharedString, copy| {
            if !value.is_empty() {
                rows.push((name, key, value, copy));
            }
        };
        add(
            "globe",
            "peers.details.domain",
            peer.fqdn.clone().into(),
            true,
        );
        add(
            "map-pin",
            "peers.details.netbirdIp",
            model::bare_ip(&peer.ip).to_string().into(),
            true,
        );
        add(
            "map-pin",
            "peers.details.netbirdIpv6",
            model::bare_ip(&peer.ipv6).to_string().into(),
            true,
        );
        if connected {
            add(
                "chevrons-left-right-ellipsis",
                "peers.details.connection",
                t(if peer.relayed {
                    "peers.details.relayed"
                } else {
                    "peers.details.p2p"
                }),
                false,
            );
            if peer.relayed {
                add(
                    "waypoints",
                    "peers.details.relayAddress",
                    peer.relay_address.clone().into(),
                    true,
                );
            }
            if let Some(ms) = model::latency_ms(peer) {
                add(
                    "gauge",
                    "peers.details.latency",
                    model::format_latency(ms).into(),
                    false,
                );
            }
            add(
                "arrow-up-down",
                "peers.details.bytes",
                format!(
                    "↓ {}   ↑ {}",
                    model::format_bytes(peer.bytes_rx),
                    model::format_bytes(peer.bytes_tx)
                )
                .into(),
                false,
            );
            add(
                "handshake",
                "peers.details.lastHandshake",
                model::time_ago(peer.last_wireguard_handshake.as_ref(), now),
                false,
            );
        }
        add(
            "clock",
            "peers.details.statusSince",
            model::time_ago(peer.conn_status_update.as_ref(), now),
            false,
        );
        add(
            "layers",
            "peers.details.networks",
            peer.networks.join(", ").into(),
            false,
        );
        if connected {
            let ice = |kind: &str, endpoint: &str| -> SharedString {
                match (kind, endpoint) {
                    ("" | "-", _) => "".into(),
                    (kind, "") => kind.to_string().into(),
                    (kind, endpoint) => format!("{kind} {endpoint}").into(),
                }
            };
            add(
                "monitor",
                "peers.details.localIce",
                ice(
                    &peer.local_ice_candidate_type,
                    &peer.local_ice_candidate_endpoint,
                ),
                false,
            );
            add(
                "radio",
                "peers.details.remoteIce",
                ice(
                    &peer.remote_ice_candidate_type,
                    &peer.remote_ice_candidate_endpoint,
                ),
                false,
            );
        }
        add(
            "key-round",
            "peers.details.publicKey",
            peer.pub_key.clone().into(),
            true,
        );
        column()
            .id("peer-details")
            .role(Role::Dialog)
            .aria_label(t("peers.dialog.title"))
            .absolute()
            .inset_0()
            .occlude()
            .bg(p.panel())
            .child(
                row()
                    .flex_none()
                    .p_3()
                    .gap_2()
                    .border_b_1()
                    .border_color(p.border())
                    .child(
                        icon_button("back", "arrow-left", t("common.close"), cx).on_click(
                            cx.listener(|this, _, _, cx| {
                                this.detail = None;
                                cx.notify();
                            }),
                        ),
                    )
                    .child(status_dot(status_color(status, &p)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(p.title())
                            .child(model::peer_name(peer)),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(p.muted())
                            .child(status_label(status)),
                    ),
            )
            .child(
                column()
                    .id("details")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px_4()
                    .py_2()
                    .children(rows.into_iter().enumerate().map(
                        |(index, (name, key, value, copy))| {
                            row()
                                .flex_none()
                                .min_h(px(38.))
                                .gap_3()
                                .border_b_1()
                                .border_color(p.border().opacity(0.6))
                                .text_sm()
                                .child(icon(name, 14., p.gray(400)))
                                .child(div().flex_none().text_color(p.muted()).child(t(key)))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_right()
                                        .font_family(MONO)
                                        .text_xs()
                                        .text_color(p.text())
                                        .child(value.clone()),
                                )
                                .when(copy, |s| {
                                    s.child(Clipboard::new(("copy-detail", index)).value(value))
                                })
                        },
                    )),
            )
    }

    fn side_panel(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::of(cx);
        let state = self.state.read(cx);
        let connected = state.connected();
        let detail = self
            .detail
            .as_ref()
            .filter(|_| connected)
            .and_then(|key| state.peers().iter().find(|peer| peer.pub_key == *key))
            .cloned();
        let body = if !connected {
            empty_state(
                "server-off",
                t("notConnected.title"),
                t("notConnected.description"),
                cx,
            )
            .into_any_element()
        } else {
            match self.panel {
                Panel::Peers => self.peers(cx),
                Panel::Resources => self.resources(cx),
            }
        };
        column()
            .relative()
            .flex_1()
            .min_w_0()
            .m(px(20.))
            .ml_0()
            .rounded(px(12.))
            .overflow_hidden()
            .bg(p.panel())
            .border_1()
            .border_color(p.border())
            .child(self.tabs(cx))
            .child(div().flex_1().min_h_0().child(body))
            .when_some(detail, |s, peer| s.child(self.peer_details(&peer, cx)))
    }

    /// Replaces the whole window while the daemon cannot be used.
    fn offline_layer(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let p = Palette::of(cx);
        let (title, description, action) = match self.state.read(cx).status {
            Status::Unavailable => (
                "daemon.unavailable.title",
                "daemon.unavailable.description",
                Some((
                    "daemon.unavailable.docsLink",
                    "https://docs.netbird.io/how-to/installation",
                )),
            ),
            Status::AccessDenied => (
                "daemon.accessDenied.title",
                "daemon.accessDenied.description",
                None,
            ),
            Status::Outdated => (
                "daemon.outdated.title",
                "daemon.outdated.description",
                Some((
                    "daemon.outdated.download",
                    "https://docs.netbird.io/how-to/installation",
                )),
            ),
            _ => return None,
        };
        Some(
            column()
                .absolute()
                .inset_0()
                .occlude()
                .bg(p.background())
                .items_center()
                .justify_center()
                .gap_4()
                .child(div().h(px(170.)).child(empty_state(
                    "server-off",
                    t(title),
                    t(description),
                    cx,
                )))
                .when_some(action, |s, (label, url)| {
                    s.child(
                        button("docs", t(label), Kind::Secondary, true, cx)
                            .on_click(move |_, _, cx| cx.open_url(url)),
                    )
                }),
        )
    }
}

fn no_results(cx: &App) -> AnyElement {
    empty_state(
        "search",
        t("common.noResults.title"),
        t("common.noResults.description"),
        cx,
    )
    .into_any_element()
}

fn status_color(status: PeerStatus, p: &Palette) -> Hsla {
    match status {
        PeerStatus::Connected | PeerStatus::Idle => p.green,
        PeerStatus::Connecting => p.yellow,
        PeerStatus::Offline => p.gray(500),
    }
}

fn status_label(status: PeerStatus) -> SharedString {
    t(match status {
        PeerStatus::Connected => "peers.status.connected",
        PeerStatus::Connecting => "peers.status.connecting",
        PeerStatus::Idle => "peers.filter.online",
        PeerStatus::Offline => "peers.filter.offline",
    })
}

fn peer_row(peer: &proto::PeerState, index: usize, cx: &mut Context<MainWindow>) -> AnyElement {
    let p = Palette::of(cx);
    let status = model::peer_status(peer);
    let name = model::peer_name(peer);
    let latency = model::latency_ms(peer).filter(|_| status == PeerStatus::Connected);
    let key = peer.pub_key.clone();
    pressable(row().id(("peer", index)), cx)
        .role(Role::Button)
        .aria_label(tf(
            "peers.row.label",
            &[("name", &name), ("status", &status_label(status))],
        ))
        .w_full()
        .h(px(54.))
        .px_4()
        .gap_3()
        .hover(move |s| s.bg(p.hover()))
        .child(status_dot(status_color(status, &p)))
        .child(
            column()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .truncate()
                        .text_sm()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(p.text())
                        .child(name),
                )
                .child(
                    div()
                        .font_family(MONO)
                        .text_xs()
                        .text_color(p.muted())
                        .child(model::bare_ip(&peer.ip).to_string()),
                ),
        )
        .when_some(latency, |s, ms| {
            s.child(
                div()
                    .text_xs()
                    .text_color(if ms < 100. { p.green } else { p.yellow })
                    .child(model::format_latency(ms)),
            )
        })
        .child(icon("chevron-right", 14., p.gray(500)))
        .on_click(cx.listener(move |this, _, _, cx| {
            this.detail = Some(key.clone());
            cx.notify();
        }))
        .into_any_element()
}

fn network_row(
    state: &Entity<AppState>,
    network: &proto::Network,
    index: usize,
    locked: bool,
    cx: &App,
) -> AnyElement {
    let p = Palette::of(cx);
    let selected = network.selected;
    let id = network.id.clone();
    let state = state.clone();
    row()
        .w_full()
        .h(px(54.))
        .px_4()
        .gap_3()
        .child(icon(
            if network.domains.is_empty() {
                "network"
            } else {
                "globe"
            },
            16.,
            p.gray(400),
        ))
        .child(
            column()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .truncate()
                        .text_sm()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(p.text())
                        .child(network.id.clone()),
                )
                .child(
                    div()
                        .truncate()
                        .font_family(MONO)
                        .text_xs()
                        .text_color(p.muted())
                        .child(model::network_target(network)),
                ),
        )
        .child(switch(
            ("network", index),
            tf("networks.row.toggle", &[("name", &network.id)]),
            selected,
            !locked,
            20.,
            cx,
            move |_, _, cx| {
                let id = id.clone();
                state.update(cx, |state, cx| {
                    state.select_networks(vec![id], !selected, cx)
                });
            },
        ))
        .into_any_element()
}

impl Render for MainWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::of(cx);
        // Menus make no sense once what they act on is gone.
        if self.state.read(cx).status.offline() {
            self.menu = None;
        }
        let body = row()
            .relative()
            .flex_1()
            .min_h_0()
            .items_stretch()
            .child(
                div()
                    .relative()
                    .flex_none()
                    .w(px(NARROW))
                    .h_full()
                    .child(self.connection(cx))
                    .child(self.header(cx))
                    .children(self.exit_node_card(cx)),
            )
            .when(self.advanced, |s| s.child(self.side_panel(cx)))
            .children(self.offline_layer(cx))
            .children(self.menu_layer(cx))
            .children(modals::layer(&self.state, false, cx));
        column()
            .size_full()
            .track_focus(&self.focus)
            .key_context("Rondine")
            .on_key_down(cx.listener(Self::on_key))
            .bg(p.background())
            .text_color(p.text())
            .when(
                matches!(window.window_decorations(), Decorations::Client { .. }),
                |s| s.child(TitleBar::new().child("Rondine")),
            )
            .child(body)
    }
}
