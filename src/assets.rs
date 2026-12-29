use rust_embed::RustEmbed;

/// The tray process carries only what it shows.
#[cfg(not(feature = "ui"))]
#[derive(RustEmbed)]
#[folder = "assets"]
#[include = "tray/*"]
#[include = "locales/*"]
pub struct Embedded;

#[cfg(feature = "ui")]
#[derive(RustEmbed)]
#[folder = "assets"]
#[exclude = "tray/*"]
#[exclude = "screenshots/*"]
pub struct Embedded;

#[cfg(feature = "ui")]
pub use ui::{Assets, fonts};

#[cfg(feature = "ui")]
mod ui {
    use std::borrow::Cow;

    use gpui_kit::{AssetSource, SharedString};

    use super::Embedded;

    /// Our own files first, then the icons gpui-component needs.
    pub struct Assets;

    impl AssetSource for Assets {
        fn load(&self, path: &str) -> gpui_kit::Result<Option<Cow<'static, [u8]>>> {
            match Embedded::get(path) {
                Some(file) => Ok(Some(file.data)),
                None => gpui_kit::assets::Assets.load(path),
            }
        }

        fn list(&self, path: &str) -> gpui_kit::Result<Vec<SharedString>> {
            gpui_kit::assets::Assets.list(path)
        }
    }

    pub fn fonts() -> Vec<Cow<'static, [u8]>> {
        [
            "fonts/inter-variable.ttf",
            "fonts/jetbrains-mono-variable.ttf",
        ]
        .into_iter()
        .filter_map(Embedded::get)
        .map(|file| file.data)
        .collect()
    }
}
