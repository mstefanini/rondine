//! Small building blocks shared by both windows.

use gpui_kit::{
    AnimationExt as _, App, ClickEvent, Div, ElementId, FontWeight, Hsla, InteractiveElement as _,
    IntoElement, ParentElement as _, Pixels, Role, SharedString, SpringAnimation, SpringConfig,
    Stateful, StatefulInteractiveElement as _, Styled as _, Svg, Toggled, Window, div,
    prelude::FluentBuilder as _, px, svg, white,
};

use crate::theme::Palette;

pub fn icon(name: &str, size: f32, color: Hsla) -> Svg {
    svg()
        .path(format!("icons/{name}.svg"))
        .size(px(size))
        .flex_none()
        .text_color(color)
}

pub fn row() -> Div {
    div().flex().flex_row().items_center()
}

pub fn column() -> Div {
    div().flex().flex_col()
}

/// Adds what every clickable element needs to work with the keyboard.
pub fn pressable(element: Stateful<Div>, cx: &App) -> Stateful<Div> {
    let ring = Palette::of(cx).accent;
    element
        .cursor_pointer()
        .tab_index(0)
        .focus_visible(move |s| s.border_1().border_color(ring))
}

pub fn icon_button(
    id: impl Into<ElementId>,
    name: &str,
    label: impl Into<SharedString>,
    cx: &App,
) -> Stateful<Div> {
    let p = Palette::of(cx);
    pressable(div().id(id), cx)
        .role(Role::Button)
        .aria_label(label)
        .size(px(32.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(6.))
        .hover(move |s| s.bg(p.hover()))
        .child(icon(name, 16., p.gray(300)))
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Primary,
    Secondary,
    Danger,
}

pub fn button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    kind: Kind,
    enabled: bool,
    cx: &App,
) -> Stateful<Div> {
    let p = Palette::of(cx);
    let label = label.into();
    let (background, hover, text) = match kind {
        Kind::Primary => (p.accent, p.accent_hover, white()),
        Kind::Secondary => (p.gray(920), p.gray(900), p.text()),
        Kind::Danger => (p.red, p.red.opacity(0.85), white()),
    };
    let base = div().id(id);
    let base = if enabled { pressable(base, cx) } else { base };
    base.role(Role::Button)
        .aria_label(label.clone())
        .h(px(36.))
        .px_4()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .gap_2()
        .rounded(px(6.))
        .bg(background)
        .text_color(text)
        .text_sm()
        .font_weight(FontWeight::MEDIUM)
        .when(kind == Kind::Secondary, |s| {
            s.border_1().border_color(p.border())
        })
        .map(|s| {
            if enabled {
                s.hover(move |s| s.bg(hover))
            } else {
                s.opacity(0.5)
            }
        })
        .child(label)
}

/// A sliding switch, scaled from its height.
pub fn switch(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    on: bool,
    enabled: bool,
    height: f32,
    cx: &App,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let p = Palette::of(cx);
    let width = (height * 11. / 6.).round();
    let inset = (height / 12.).max(2.);
    let thumb = height - 2. * inset;
    let target: Pixels = px(if on { width - inset - thumb } else { inset });
    let base = div().id(id);
    let base = if enabled {
        base.cursor_pointer().tab_index(0).on_click(on_click)
    } else {
        base
    };
    base.role(Role::Switch)
        .aria_label(label)
        .aria_toggled(if on { Toggled::True } else { Toggled::False })
        .relative()
        .flex_none()
        .w(px(width))
        .h(px(height))
        .rounded_full()
        .bg(if on { p.accent } else { p.gray(700) })
        .when(!enabled, |s| s.opacity(0.6))
        .focus_visible(move |s| s.border_2().border_color(p.gray(50)))
        .child(
            div()
                .absolute()
                .top(px(inset))
                .size(px(thumb))
                .rounded_full()
                .bg(white())
                .with_spring(
                    "thumb",
                    SpringAnimation::new(SpringConfig::new(500., 42., 1.))
                        .to(target)
                        .with_epsilon(0.25),
                    |thumb, left| thumb.left(left),
                ),
        )
}

pub fn status_dot(color: Hsla) -> Div {
    div().size(px(8.)).flex_none().rounded_full().bg(color)
}

pub fn square_icon(name: &str, cx: &App) -> Div {
    let p = Palette::of(cx);
    div()
        .size(px(36.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(6.))
        .bg(p.gray(920))
        .border_1()
        .border_color(p.border())
        .child(icon(name, 16., p.gray(200)))
}

/// Centered placeholder for an empty list.
pub fn empty_state(
    name: &str,
    title: impl IntoElement,
    description: impl IntoElement,
    cx: &App,
) -> Div {
    let p = Palette::of(cx);
    column()
        .size_full()
        .items_center()
        .justify_center()
        .gap_1()
        .px_10()
        .child(square_icon(name, cx).mb_2())
        .child(
            div()
                .text_color(p.text())
                .font_weight(FontWeight::MEDIUM)
                .child(title),
        )
        .child(
            div()
                .max_w(px(340.))
                .text_center()
                .text_sm()
                .text_color(p.muted())
                .child(description),
        )
}

/// A floating panel for menus.
pub fn menu_panel(id: impl Into<ElementId>, width: f32, cx: &App) -> Stateful<Div> {
    let p = Palette::of(cx);
    column()
        .id(id)
        .role(Role::Menu)
        .occlude()
        .absolute()
        .w(px(width))
        .max_h(px(360.))
        .overflow_y_scroll()
        .p_1()
        .gap_0p5()
        .rounded(px(8.))
        .bg(p.panel())
        .border_1()
        .border_color(p.border())
        .shadow_lg()
}

pub fn menu_item(
    id: impl Into<ElementId>,
    icon_name: Option<&str>,
    label: impl Into<SharedString>,
    checked: bool,
    cx: &App,
) -> Stateful<Div> {
    let p = Palette::of(cx);
    let label = label.into();
    pressable(row().id(id), cx)
        .role(Role::MenuItem)
        .aria_label(label.clone())
        .min_h(px(34.))
        .flex_none()
        .px_2()
        .gap_2()
        .rounded(px(5.))
        .text_sm()
        .text_color(p.text())
        .hover(move |s| s.bg(p.hover()))
        .when_some(icon_name, |s, name| s.child(icon(name, 14., p.gray(300))))
        .child(div().flex_1().min_w_0().truncate().child(label))
        .when(checked, |s| s.child(icon("check", 14., p.accent)))
}

pub fn menu_separator(cx: &App) -> Div {
    div()
        .h(px(1.))
        .flex_none()
        .my_1()
        .bg(Palette::of(cx).border())
}

/// Buttons of which exactly one is selected.
pub fn segmented<T: Copy + PartialEq + 'static>(
    id: &'static str,
    options: &[(T, SharedString)],
    selected: T,
    enabled: bool,
    cx: &App,
    on_select: impl Fn(T, &mut Window, &mut App) + Clone + 'static,
) -> Div {
    let p = Palette::of(cx);
    row()
        .flex_none()
        .p_0p5()
        .rounded(px(7.))
        .bg(p.gray(920))
        .border_1()
        .border_color(p.border())
        .when(!enabled, |s| s.opacity(0.6))
        .children(options.iter().enumerate().map(|(index, (value, label))| {
            let value = *value;
            let active = value == selected;
            let on_select = on_select.clone();
            let segment = div().id((id, index));
            let segment = if enabled {
                pressable(segment, cx).on_click(move |_, window, cx| on_select(value, window, cx))
            } else {
                segment
            };
            segment
                .role(Role::RadioButton)
                .aria_label(label.clone())
                .aria_toggled(if active {
                    Toggled::True
                } else {
                    Toggled::False
                })
                .px_3()
                .py_1()
                .rounded(px(5.))
                .text_sm()
                .text_color(if active { p.title() } else { p.muted() })
                .when(active, |s| s.bg(p.gray(if p.dark { 850 } else { 950 })))
                .child(label.clone())
        }))
}
