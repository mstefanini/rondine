//! Message catalogue, taken from the upstream client.

#[cfg(not(feature = "ui"))]
use std::sync::Arc;
use std::{
    collections::HashMap,
    sync::{LazyLock, RwLock},
};

use serde::Deserialize;

use crate::assets::Embedded;

#[cfg(feature = "ui")]
pub use gpui_kit::SharedString;
#[cfg(not(feature = "ui"))]
pub type SharedString = Arc<str>;

type Catalog = HashMap<String, String>;

static ENGLISH: LazyLock<Catalog> = LazyLock::new(|| load("en").unwrap_or_default());
/// `None` for English, which other languages fall back to.
static CURRENT: RwLock<Option<Catalog>> = RwLock::new(None);

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Language {
    pub code: String,
    pub display_name: String,
}

fn load(code: &str) -> Option<Catalog> {
    let file = Embedded::get(&format!("locales/{code}.json"))?;
    let mut catalog: Catalog = serde_json::from_slice(&file.data).ok()?;
    if cfg!(not(any(feature = "ui", test))) {
        catalog.retain(|key, _| in_tray(key));
        catalog.shrink_to_fit();
    }
    Some(catalog)
}

/// Whether the tray process uses a message; it does not keep the others.
fn in_tray(key: &str) -> bool {
    [
        "tray.",
        "notify.",
        "connect.status.",
        "exitNodes.none",
        "profile.ownedByAnother.name",
    ]
    .iter()
    .any(|prefix| key.starts_with(prefix))
}

pub fn languages() -> Vec<Language> {
    #[derive(Deserialize)]
    struct Index {
        languages: Vec<Language>,
    }
    Embedded::get("locales/_index.json")
        .and_then(|file| serde_json::from_slice::<Index>(&file.data).ok())
        .map(|index| index.languages)
        .unwrap_or_default()
}

/// The supported language matching the POSIX locale environment, else English.
pub fn system_language() -> String {
    let locale = ["LC_ALL", "LC_MESSAGES", "LANG"]
        .iter()
        .filter_map(|name| std::env::var(name).ok())
        .find(|value| !value.is_empty())
        .unwrap_or_default();
    match_language(&locale, &languages())
}

fn match_language(locale: &str, supported: &[Language]) -> String {
    let tag = locale
        .split(['.', '@'])
        .next()
        .unwrap_or_default()
        .replace('_', "-");
    let base = tag.split('-').next().unwrap_or_default();
    supported
        .iter()
        .find(|l| l.code.eq_ignore_ascii_case(&tag))
        .or_else(|| supported.iter().find(|l| l.code.eq_ignore_ascii_case(base)))
        .or_else(|| {
            supported
                .iter()
                .find(|l| l.code.split('-').next() == Some(base))
        })
        .map_or_else(|| "en".to_string(), |l| l.code.clone())
}

/// Uses the language chosen in the settings, or else the system's.
pub fn apply(preference: Option<&str>) {
    let code = preference.map_or_else(system_language, str::to_string);
    *CURRENT.write().unwrap() = (code != "en").then(|| load(&code)).flatten();
}

pub fn t(key: &str) -> SharedString {
    let current = CURRENT.read().unwrap();
    match current
        .as_ref()
        .and_then(|c| c.get(key))
        .or_else(|| ENGLISH.get(key))
    {
        Some(message) => message.clone().into(),
        None => {
            log::error!("missing message {key}");
            key.to_string().into()
        }
    }
}

/// Like [`t`], replacing `{name}` placeholders.
pub fn tf(key: &str, args: &[(&str, &str)]) -> SharedString {
    let mut message = t(key).to_string();
    for (name, value) in args {
        message = message.replace(&format!("{{{name}}}"), value);
    }
    message.into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_locales() {
        let all = languages();
        assert_eq!(all.len(), 16);
        for (locale, expected) in [
            ("it_IT.UTF-8", "it"),
            ("zh_HK.UTF-8", "zh-HK"),
            ("zh_TW", "zh-CN"),
            ("C.UTF-8", "en"),
            ("", "en"),
            ("de_AT@euro", "de"),
        ] {
            assert_eq!(match_language(locale, &all), expected, "{locale}");
        }
    }

    #[test]
    fn every_language_loads() {
        for language in languages() {
            assert!(load(&language.code).is_some(), "{}", language.code);
        }
    }

    /// Guards against typos: every literal key used in the sources must exist.
    #[test]
    fn used_keys_exist() {
        fn visit(dir: &std::path::Path, missing: &mut Vec<String>) {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    visit(&path, missing);
                    continue;
                }
                let source = std::fs::read_to_string(&path).unwrap();
                for literal in source.split('"').skip(1) {
                    let namespaced = [
                        "tray.",
                        "notify.",
                        "common.",
                        "connect.",
                        "nav.",
                        "profile.",
                        "settings.",
                        "peers.",
                        "networks.",
                        "exitNodes.",
                        "daemon.",
                        "error.",
                        "approval.",
                        "browserLogin.",
                        "sessionExpiration.",
                        "header.",
                        "notConnected.",
                    ]
                    .iter()
                    .any(|prefix| literal.starts_with(prefix));
                    let is_key = namespaced
                        && !literal.ends_with(['.', '-'])
                        && !literal.ends_with(".rs")
                        && !literal.contains("netbird.io")
                        && literal
                            .chars()
                            .all(|c| c.is_ascii_alphanumeric() || "._".contains(c));
                    // Settings rows and questions derive two keys from one prefix.
                    let has = |suffix: &str| ENGLISH.contains_key(&format!("{literal}.{suffix}"));
                    let known = ENGLISH.contains_key(literal)
                        || (has("label") && has("help"))
                        || (has("title") && has("message"));
                    if is_key && !known {
                        missing.push(format!("{}: {literal}", path.display()));
                    }
                }
            }
        }
        for file in ["resident.rs", "tray.rs"] {
            let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
            let source = std::fs::read_to_string(path.join(file)).unwrap();
            for key in source.split('"').filter(|s| ENGLISH.contains_key(*s)) {
                assert!(in_tray(key), "{key} is not kept for the tray process");
            }
        }
        let mut missing = Vec::new();
        visit(
            &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
            &mut missing,
        );
        assert!(missing.is_empty(), "{missing:#?}");
    }
}
