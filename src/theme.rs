//! The official client's colours, applied to gpui-component's theme as well.

use gpui_kit::{
    App, Global, Hsla, WindowAppearance,
    component::theme::{Theme, ThemeMode},
    px, rgb,
};

use crate::prefs::ThemePref;

pub const SANS: &str = "Inter Variable";
pub const MONO: &str = "JetBrains Mono";

/// (step, dark, light)
const GRAYS: &[(u16, u32, u8)] = &[
    (50, 0xf4f6f7, 26),
    (100, 0xe4e7e9, 33),
    (200, 0xcbd2d6, 50),
    (250, 0xb7c0c6, 58),
    (300, 0xa3adb5, 77),
    (350, 0x8f9ca8, 92),
    (400, 0x7c8994, 108),
    (500, 0x616e79, 135),
    (600, 0x535d67, 154),
    (700, 0x474e57, 209),
    (800, 0x3f444b, 226),
    (850, 0x363b40, 234),
    (900, 0x2e3238, 238),
    (910, 0x2b2f33, 240),
    (920, 0x25282d, 243),
    (930, 0x25282c, 246),
    (935, 0x1f2124, 248),
    (940, 0x1c1e21, 250),
    (950, 0x181a1d, 252),
];

#[derive(Clone, Copy)]
pub struct Palette {
    pub dark: bool,
    pub accent: Hsla,
    pub accent_hover: Hsla,
    pub green: Hsla,
    pub yellow: Hsla,
    pub red: Hsla,
}

impl Global for Palette {}

impl Palette {
    fn new(dark: bool) -> Self {
        Self {
            dark,
            accent: rgb(0xf68330).into(),
            accent_hover: rgb(0xf46d1b).into(),
            green: rgb(if dark { 0x31c48d } else { 0x0e9f6e }).into(),
            yellow: rgb(if dark { 0xfaca15 } else { 0xc27803 }).into(),
            red: rgb(if dark { 0xf05252 } else { 0xe02424 }).into(),
        }
    }

    pub fn of(cx: &App) -> Self {
        *cx.global()
    }

    /// `nb-gray-<step>`: high steps are backgrounds, low steps text, in both modes.
    pub fn gray(&self, step: u16) -> Hsla {
        let (_, dark, light) = GRAYS
            .iter()
            .find(|(s, ..)| *s == step)
            .unwrap_or_else(|| panic!("no gray {step}"));
        if self.dark {
            rgb(*dark).into()
        } else {
            let light = u32::from(*light);
            rgb(light << 16 | light << 8 | light).into()
        }
    }

    pub fn background(&self) -> Hsla {
        self.gray(950)
    }

    pub fn panel(&self) -> Hsla {
        if self.dark {
            self.gray(940)
        } else {
            rgb(0xffffff).into()
        }
    }

    pub fn border(&self) -> Hsla {
        self.gray(if self.dark { 900 } else { 800 })
    }

    pub fn hover(&self) -> Hsla {
        self.gray(if self.dark { 930 } else { 900 })
    }

    pub fn title(&self) -> Hsla {
        self.gray(100)
    }

    pub fn text(&self) -> Hsla {
        self.gray(200)
    }

    pub fn muted(&self) -> Hsla {
        self.gray(if self.dark { 350 } else { 400 })
    }
}

pub fn apply(preference: ThemePref, cx: &mut App) {
    let dark = match preference {
        ThemePref::Dark => true,
        ThemePref::Light => false,
        ThemePref::System => matches!(
            cx.window_appearance(),
            WindowAppearance::Dark | WindowAppearance::VibrantDark
        ),
    };
    if cx.try_global::<Palette>().is_some_and(|p| p.dark == dark) {
        return;
    }
    let p = Palette::new(dark);
    cx.set_global(p);
    let mode = if dark {
        ThemeMode::Dark
    } else {
        ThemeMode::Light
    };
    Theme::change(mode, None, cx);
    Theme::update(cx, |theme| {
        theme.font_family = SANS.into();
        theme.mono_font_family = MONO.into();
        theme.radius = px(6.);
        let c = &mut theme.colors;
        c.background = p.background();
        c.foreground = p.title();
        c.border = p.border();
        c.input = p.gray(if p.dark { 850 } else { 700 });
        c.ring = p.accent;
        c.caret = p.title();
        c.popover = p.panel();
        c.popover_foreground = p.text();
        c.accent = p.hover();
        c.accent_foreground = p.title();
        c.muted = p.gray(910);
        c.muted_foreground = p.muted();
        c.primary = p.accent;
        c.primary_hover = p.accent_hover;
        c.primary_active = p.accent_hover;
        c.primary_foreground = rgb(0xffffff).into();
        c.selection = p.accent.opacity(0.35);
        c.scrollbar_thumb = p.gray(700);
        c.scrollbar_thumb_hover = p.gray(600);
    });
    cx.refresh_windows();
}
