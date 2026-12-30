//! Files in the user's configuration directory: our own preferences, plus the
//! per-profile state shared with the `netbird` command line client.

use std::{
    io::Write,
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

pub const APP_ID: &str = "rondine";

/// Names the desktop entry of the packages, and the Flatpak. Windows must report
/// the id of the entry in use; see [`crate::desktop::id`].
pub const DESKTOP_ID: &str = "io.github.mstefanini.Rondine";

/// Whether this is the Flatpak build, which cannot start host programs.
pub fn sandboxed() -> bool {
    Path::new("/.flatpak-info").exists()
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemePref {
    #[default]
    System,
    Light,
    Dark,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Prefs {
    pub theme: ThemePref,
    /// `None` follows the system locale.
    pub language: Option<String>,
    pub advanced_view: bool,
    pub keep_connected_on_quit: bool,
}

pub fn config_home() -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .unwrap_or_else(|| home().join(".config"))
}

/// The user's own configuration directory, even inside Flatpak, where
/// `XDG_CONFIG_HOME` points at one private to the application.
pub fn host_config_home() -> PathBuf {
    if !sandboxed() {
        return config_home();
    }
    std::env::var_os("HOST_XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .unwrap_or_else(|| home().join(".config"))
}

pub fn home() -> PathBuf {
    std::env::var_os("HOME").map_or_else(|| "/".into(), PathBuf::from)
}

/// Replaces `path` atomically with a file only the user can read.
pub(crate) fn write_private(path: &Path, content: &[u8]) -> Result<()> {
    let dir = path.parent().context("path has no parent")?;
    std::fs::create_dir_all(dir)?;
    let mut name = path.file_name().context("path has no name")?.to_owned();
    name.push(".tmp");
    let temporary = dir.join(name);
    let _ = std::fs::remove_file(&temporary);
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&temporary)?
        .write_all(content)?;
    std::fs::rename(&temporary, path).with_context(|| format!("write {}", path.display()))
}

impl Prefs {
    fn path() -> PathBuf {
        config_home().join(APP_ID).join("preferences.json")
    }

    pub fn load() -> Self {
        match std::fs::read(Self::path()) {
            Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_else(|err| {
                log::warn!("ignoring unreadable preferences: {err}");
                Self::default()
            }),
            Err(_) => Self::default(),
        }
    }

    pub fn save(&self) -> Result<()> {
        write_private(&Self::path(), &serde_json::to_vec_pretty(self)?)
    }
}

/// `~/.config/netbird`, where the official clients keep user-side profile state.
fn netbird_dir() -> PathBuf {
    host_config_home().join("netbird")
}

fn profile_state_path(dir: &Path, id: &str) -> Result<PathBuf> {
    // Ids come from the daemon; never let one address a file outside `dir`.
    if id.is_empty() || id.starts_with('.') || id.contains(['/', '\0']) {
        bail!("invalid profile id {id:?}");
    }
    Ok(dir.join(format!("{id}.state.json")))
}

#[derive(Default, Serialize, Deserialize)]
struct ProfileState {
    #[serde(default)]
    email: String,
    #[serde(flatten)]
    other: serde_json::Map<String, serde_json::Value>,
}

fn read_state(dir: &Path, id: &str) -> Option<ProfileState> {
    let bytes = std::fs::read(profile_state_path(dir, id).ok()?).ok()?;
    serde_json::from_slice(&bytes).ok()
}

pub fn profile_email(id: &str) -> Option<String> {
    read_state(&netbird_dir(), id)
        .map(|state| state.email)
        .filter(|email| !email.is_empty())
}

pub fn set_profile_email(id: &str, email: &str) -> Result<()> {
    let dir = netbird_dir();
    let mut state = read_state(&dir, id).unwrap_or_default();
    state.email = email.to_string();
    write_private(&profile_state_path(&dir, id)?, &serde_json::to_vec(&state)?)
}

pub fn remove_profile_state(id: &str) -> Result<()> {
    match std::fs::remove_file(profile_state_path(&netbird_dir(), id)?) {
        Err(err) if err.kind() != std::io::ErrorKind::NotFound => Err(err.into()),
        _ => Ok(()),
    }
}

/// Keeps `netbird up` on the profile selected here.
pub fn set_active_profile(id: &str) -> Result<()> {
    write_private(&netbird_dir().join("active_profile.txt"), id.as_bytes())
}

fn autostart_path() -> PathBuf {
    config_home().join("autostart").join("rondine.desktop")
}

pub fn autostart_enabled() -> bool {
    std::fs::read_to_string(autostart_path()).is_ok_and(|entry| {
        !entry
            .lines()
            .any(|line| line.trim().eq_ignore_ascii_case("Hidden=true"))
    })
}

pub fn set_autostart(enabled: bool) -> Result<()> {
    let path = autostart_path();
    if !enabled {
        return match std::fs::remove_file(&path) {
            Err(err) if err.kind() != std::io::ErrorKind::NotFound => Err(err.into()),
            _ => Ok(()),
        };
    }
    let entry = format!(
        "[Desktop Entry]\nType=Application\nName=Rondine\nComment=Desktop client for NetBird\n\
         Exec={} --minimized\nIcon={}\nTerminal=false\nX-GNOME-Autostart-enabled=true\n",
        launcher()?,
        crate::desktop::id(),
    );
    write_private(&path, entry.as_bytes())
}

/// The command that starts Rondine, for the `Exec` key of a desktop entry.
pub fn launcher() -> Result<String> {
    let exe = std::env::current_exe()?;
    let appimage = appimage_file(
        &exe,
        std::env::var_os("APPDIR").map(PathBuf::from),
        std::env::var_os("APPIMAGE").map(PathBuf::from),
    );
    let exe = appimage.map_or_else(|| beside(&exe, "rondine"), Ok)?;
    let exe = exe.to_str().context("executable path is not UTF-8")?;
    Ok(desktop_quote(exe))
}

/// The AppImage that `exe` runs from, whose own path is in a temporary mount.
/// Programs started from another AppImage inherit its variables, hence the check.
fn appimage_file(exe: &Path, mount: Option<PathBuf>, file: Option<PathBuf>) -> Option<PathBuf> {
    let mount = mount.filter(|mount| mount.is_absolute())?;
    file.filter(|file| file.is_absolute() && exe.starts_with(mount))
}

/// Another of our programs, installed in the same directory. Finds the new
/// version after an upgrade replaced the file that is running.
pub fn beside(exe: &Path, name: &str) -> Result<PathBuf> {
    let path = exe.with_file_name(name);
    if !path.exists() {
        // `cargo run` builds only one of the two programs.
        let hint = if cfg!(debug_assertions) && name == "rondine-ui" {
            "; build both with `make debug`"
        } else {
            ""
        };
        bail!("{} is missing{hint}", path.display());
    }
    Ok(path)
}

/// Quotes an `Exec` argument following the Desktop Entry Specification.
fn desktop_quote(arg: &str) -> String {
    let mut quoted = String::from("\"");
    for c in arg.chars() {
        match c {
            // Escaped once for the quoting rule and once for the string type.
            '"' | '`' | '$' => quoted.extend(['\\', '\\', c]),
            '\\' => quoted.push_str("\\\\\\\\"),
            '%' => quoted.push_str("%%"),
            _ => quoted.push(c),
        }
    }
    quoted.push('"');
    quoted
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_escaping_profile_ids() {
        let dir = Path::new("/x");
        for id in ["", "../a", "a/b", ".hidden"] {
            assert!(profile_state_path(dir, id).is_err(), "{id}");
        }
        assert_eq!(
            profile_state_path(dir, "abc").unwrap(),
            Path::new("/x/abc.state.json")
        );
    }

    #[test]
    fn finds_own_appimage() {
        let find = |exe: &str| {
            appimage_file(
                Path::new(exe),
                Some("/tmp/.mount_x".into()),
                Some("/home/u/R.AppImage".into()),
            )
        };
        let found = find("/tmp/.mount_x/usr/bin/rondine");
        assert_eq!(found, Some("/home/u/R.AppImage".into()));
        // Started from a terminal that is an AppImage itself.
        assert_eq!(find("/usr/bin/rondine"), None);
        assert_eq!(
            appimage_file(Path::new("/usr/bin/rondine"), None, None),
            None
        );
    }

    #[test]
    fn finds_programs_beside() {
        let dir = std::env::temp_dir().join(format!("rondine-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("rondine"), "").unwrap();
        // How Linux reports a running program whose file was replaced.
        let exe = dir.join("rondine-ui (deleted)");
        let found = beside(&exe, "rondine");
        let missing = beside(&exe, "other");
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(found.unwrap(), dir.join("rondine"));
        assert!(missing.is_err());
    }

    #[test]
    fn quotes_exec() {
        assert_eq!(desktop_quote("/opt/my app/x%"), "\"/opt/my app/x%%\"");
        assert_eq!(desktop_quote("a$b"), "\"a\\\\$b\"");
    }

    #[test]
    fn keeps_unknown_state_fields() {
        let state: ProfileState = serde_json::from_str(r#"{"email":"a","x":1}"#).unwrap();
        assert_eq!(serde_json::to_value(&state).unwrap()["x"], 1);
    }
}
