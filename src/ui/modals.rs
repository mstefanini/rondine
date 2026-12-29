//! Dialogs drawn over whichever window they concern.

use gpui_kit::{
    AnyElement, App, Entity, FontWeight, InteractiveElement as _, IntoElement as _,
    ParentElement as _, Role, SharedString, StatefulInteractiveElement as _, Styled as _,
    component::clipboard::Clipboard, div, prelude::FluentBuilder as _, px,
};

use super::widgets::*;
use crate::{
    i18n::{t, tf},
    model::{short_fingerprint, unix_now},
    state::{APPROVAL_ARMING, AppState, Approval, Modal},
    theme::{MONO, Palette},
};

/// A dimmed layer that blocks the window below, with a card in the middle.
pub fn overlay(width: f32, title: SharedString, cx: &App, body: gpui_kit::Div) -> gpui_kit::Div {
    let p = Palette::of(cx);
    div()
        .absolute()
        .inset_0()
        .occlude()
        .flex()
        .items_center()
        .justify_center()
        .bg(gpui_kit::black().opacity(0.55))
        .child(
            body.id("dialog")
                .role(Role::Dialog)
                .aria_label(title.clone())
                .w(px(width))
                .p_5()
                .gap_3()
                .rounded(px(12.))
                .bg(p.panel())
                .border_1()
                .border_color(p.border())
                .shadow_xl(),
        )
}

fn heading(title: SharedString, cx: &App) -> gpui_kit::Div {
    div()
        .text_color(Palette::of(cx).title())
        .font_weight(FontWeight::SEMIBOLD)
        .child(title)
}

fn paragraph(text: SharedString, cx: &App) -> gpui_kit::Div {
    column()
        .text_sm()
        .text_color(Palette::of(cx).muted())
        .children(text.lines().map(|line| div().child(line.to_string())))
}

pub fn command_box(command: &SharedString, cx: &App) -> gpui_kit::Div {
    let p = Palette::of(cx);
    row()
        .gap_2()
        .p_2()
        .rounded(px(6.))
        .bg(p.gray(920))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .font_family(MONO)
                .text_xs()
                .text_color(p.text())
                .child(command.clone()),
        )
        .child(Clipboard::new("copy-command").value(command.clone()))
}

pub fn layer(state: &Entity<AppState>, in_settings: bool, cx: &App) -> Option<AnyElement> {
    let current = state.read(cx);
    if !in_settings && let Some(approval) = &current.approval {
        return Some(approval_dialog(state, approval, cx));
    }
    let click = |action: fn(&mut AppState, &mut gpui_kit::Context<AppState>)| {
        let state = state.clone();
        move |_: &gpui_kit::ClickEvent, _: &mut gpui_kit::Window, cx: &mut App| {
            state.update(cx, action)
        }
    };
    Some(match current.modal(in_settings)?.clone() {
        Modal::Error {
            title,
            message,
            command,
        } => overlay(
            330.,
            title.clone(),
            cx,
            column()
                .child(heading(title, cx))
                .child(paragraph(message, cx))
                .when_some(command, |s, command| s.child(command_box(&command, cx)))
                .child(
                    button("close", t("common.close"), Kind::Secondary, true, cx)
                        .on_click(click(AppState::dismiss_modal)),
                ),
        )
        .into_any_element(),
        Modal::Confirm {
            title,
            message,
            confirm,
            danger,
            ..
        } => overlay(
            330.,
            title.clone(),
            cx,
            column()
                .child(heading(title, cx))
                .child(paragraph(message, cx))
                .child(
                    row()
                        .justify_end()
                        .gap_2()
                        .child(
                            button("cancel", t("common.cancel"), Kind::Secondary, true, cx)
                                .on_click(click(AppState::dismiss_modal)),
                        )
                        .child(
                            button(
                                "confirm",
                                confirm,
                                if danger { Kind::Danger } else { Kind::Primary },
                                true,
                                cx,
                            )
                            .on_click(click(AppState::accept_modal)),
                        ),
                ),
        )
        .into_any_element(),
        Modal::Login { url } => {
            let p = Palette::of(cx);
            let web = url.starts_with("http");
            overlay(
                320.,
                t("browserLogin.title"),
                cx,
                column()
                    .items_center()
                    .text_center()
                    .child(square_icon("log-in", cx))
                    .child(heading(t("browserLogin.title"), cx))
                    .child(paragraph(t("browserLogin.notSeeing"), cx))
                    .child(
                        row()
                            .w_full()
                            .gap_1()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .font_family(MONO)
                                    .text_xs()
                                    .text_color(p.muted())
                                    .child(url.clone()),
                            )
                            .child(Clipboard::new("copy-url").value(url.clone())),
                    )
                    .child(
                        button("again", t("browserLogin.tryAgain"), Kind::Primary, web, cx)
                            .w_full()
                            .when(web, |s| s.on_click(move |_, _, cx| cx.open_url(&url))),
                    )
                    .child(
                        button("cancel", t("common.cancel"), Kind::Secondary, true, cx)
                            .w_full()
                            .on_click(click(AppState::cancel_login)),
                    ),
            )
            .into_any_element()
        }
    })
}

fn approval_dialog(state: &Entity<AppState>, approval: &Approval, cx: &App) -> AnyElement {
    let p = Palette::of(cx);
    let title = t(match approval.kind.as_str() {
        "vnc" => "approval.title.vnc",
        "ssh" => "approval.title.ssh",
        _ => "approval.title.default",
    });
    // The display name is only claimed; the key fingerprint is proven.
    let source_ip = Some(&approval.source_ip)
        .filter(|ip| **ip != approval.peer_name)
        .cloned()
        .unwrap_or_default();
    let fields = [
        ("approval.field.user", approval.initiator.clone()),
        (
            "approval.field.keyFingerprint",
            short_fingerprint(&approval.peer_key).unwrap_or_default(),
        ),
        ("approval.field.peer", approval.peer_name.clone()),
        ("approval.field.sourceIp", source_ip),
        ("approval.field.osUser", approval.username.clone()),
    ];
    let armed = approval.shown_at.elapsed() >= APPROVAL_ARMING;
    let seconds = (approval.deadline - unix_now()).max(0).to_string();
    let respond = |accept: bool, view_only: bool| {
        let state = state.clone();
        move |_: &gpui_kit::ClickEvent, _: &mut gpui_kit::Window, cx: &mut App| {
            state.update(cx, |state, cx| {
                state.respond_approval(accept, view_only, cx)
            })
        }
    };
    overlay(
        340.,
        title.clone(),
        cx,
        column()
            .child(heading(title, cx))
            .children(
                fields
                    .into_iter()
                    .filter(|(_, value)| !value.is_empty())
                    .map(|(key, value)| {
                        row()
                            .justify_between()
                            .gap_3()
                            .text_sm()
                            .child(div().flex_none().text_color(p.muted()).child(t(key)))
                            .child(div().min_w_0().truncate().text_color(p.text()).child(value))
                    }),
            )
            .child(paragraph(
                tf("approval.countdown", &[("seconds", &seconds)]),
                cx,
            ))
            .child(
                button(
                    "allow",
                    t("approval.action.allow"),
                    Kind::Primary,
                    armed,
                    cx,
                )
                .when(armed, |s| s.on_click(respond(true, false))),
            )
            .when(approval.kind == "vnc", |s| {
                s.child(
                    button(
                        "view-only",
                        t("approval.action.allowViewOnly"),
                        Kind::Secondary,
                        armed,
                        cx,
                    )
                    .when(armed, |s| s.on_click(respond(true, true))),
                )
            })
            .child(
                button("deny", t("approval.action.deny"), Kind::Danger, true, cx)
                    .on_click(respond(false, false)),
            ),
    )
    .into_any_element()
}
