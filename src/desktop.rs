//! Wayland windows have no icon of their own: desktops look up the desktop entry
//! named like the window. Without a package that installed one, as with an
//! AppImage or a build from source, we provide it.

use std::{
    path::{Path, PathBuf},
    sync::OnceLock,
};

use anyhow::Result;

use crate::prefs::{self, DESKTOP_ID};

const ICON: &[u8] = include_bytes!("../assets/desktop/rondine.svg");
/// Tells our entry from one that somebody installed.
const MARK: &str = "X-Rondine-Generated=true";
/// Names our entry. Under the id of the packages it would take precedence over
/// one installed later, and hide Rondine from the menu.
const LOCAL_ID: &str = "io.github.mstefanini.Rondine.Local";

pub fn data_home() -> PathBuf {
    std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .unwrap_or_else(|| prefs::home().join(".local/share"))
}

pub fn system_data_dirs() -> Vec<PathBuf> {
    std::env::var("XDG_DATA_DIRS")
        .ok()
        .filter(|dirs| !dirs.is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".into())
        .split(':')
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
        .collect()
}

/// The desktop entry that windows and notifications belong to. Settled on first
/// use, so that all windows of a process agree.
pub fn id() -> &'static str {
    static ID: OnceLock<&str> = OnceLock::new();
    ID.get_or_init(|| {
        if prefs::sandboxed() || installed(&data_home(), &system_data_dirs()) {
            DESKTOP_ID
        } else {
            LOCAL_ID
        }
    })
}

pub fn register() {
    if prefs::sandboxed() {
        return;
    }
    let result =
        prefs::launcher().and_then(|exec| register_in(&data_home(), &system_data_dirs(), &exec));
    if let Err(err) = result {
        log::warn!("register the desktop entry: {err:#}");
    }
}

fn entry_path(data: &Path, id: &str) -> PathBuf {
    data.join(format!("applications/{id}.desktop"))
}

fn icon_path(data: &Path, id: &str) -> PathBuf {
    data.join(format!("icons/hicolor/scalable/apps/{id}.svg"))
}

/// Whether an entry is ours rather than installed by somebody.
fn generated(entry: &Path) -> bool {
    std::fs::read_to_string(entry).is_ok_and(|text| text.contains(MARK))
}

/// Whether a package, `make install` or the user provided an entry.
fn installed(home: &Path, system: &[PathBuf]) -> bool {
    std::iter::once(home)
        .chain(system.iter().map(PathBuf::as_path))
        .map(|dir| entry_path(dir, DESKTOP_ID))
        .any(|entry| entry.exists() && !generated(&entry))
}

/// Not shown among the applications: it is only there to be looked up.
///
/// The icon is a path because a running Plasma doesn't notice new folders in an
/// icon theme, and we may just have created the one it is in.
fn entry(exec: &str, icon: &Path) -> String {
    let icon = icon.display();
    format!(
        "[Desktop Entry]\nType=Application\nName=Rondine\nComment=Desktop client for NetBird\n\
         Exec={exec}\nIcon={icon}\nTerminal=false\nNoDisplay=true\n\
         StartupWMClass={LOCAL_ID}\n{MARK}\n"
    )
}

/// Removes an entry of ours and its icon, and nothing else.
fn remove_generated(home: &Path, id: &str) -> Result<()> {
    let entry = entry_path(home, id);
    if generated(&entry) {
        std::fs::remove_file(&entry)?;
        let _ = std::fs::remove_file(icon_path(home, id));
    }
    Ok(())
}

fn register_in(home: &Path, system: &[PathBuf], exec: &str) -> Result<()> {
    // Version 0.1.0 used the id of the packages.
    remove_generated(home, DESKTOP_ID)?;
    if installed(home, system) {
        return remove_generated(home, LOCAL_ID);
    }
    let icon = icon_path(home, LOCAL_ID);
    if !icon.exists() {
        prefs::write_private(&icon, ICON)?;
    }
    let ours = entry_path(home, LOCAL_ID);
    let entry = entry(exec, &icon);
    if std::fs::read_to_string(&ours).ok().as_deref() != Some(entry.as_str()) {
        prefs::write_private(&ours, entry.as_bytes())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gives_way_to_installed_entries() {
        let root = std::env::temp_dir().join(format!("rondine-entry-{}", std::process::id()));
        let (home, system) = (root.join("home"), root.join("system"));
        let dirs = std::slice::from_ref(&system);
        let register = |exec| register_in(&home, dirs, exec).unwrap();
        let (ours, icon) = (entry_path(&home, LOCAL_ID), icon_path(&home, LOCAL_ID));
        let read = || std::fs::read_to_string(&ours).unwrap();

        // Left by version 0.1.0, where it hides an installed entry.
        let old = entry_path(&home, DESKTOP_ID);
        let old_icon = icon_path(&home, DESKTOP_ID);
        prefs::write_private(&old, MARK.as_bytes()).unwrap();
        prefs::write_private(&old_icon, ICON).unwrap();
        assert!(!installed(&home, dirs));
        register("a");
        assert!(!old.exists() && !old_icon.exists());

        assert!(read().contains("Exec=a\n"));
        assert!(icon.exists());
        assert!(read().contains(&format!("Icon={}\n", icon.display())));
        // The program was moved.
        register("b");
        assert!(read().contains("Exec=b\n"));

        let package = entry_path(&system, DESKTOP_ID);
        prefs::write_private(&package, b"installed").unwrap();
        assert!(installed(&home, dirs));
        register("b");
        assert!(!ours.exists() && !icon.exists());
        std::fs::remove_file(&package).unwrap();

        // As `make install` does.
        prefs::write_private(&old, b"by hand").unwrap();
        assert!(installed(&home, dirs));
        register("b");
        assert_eq!(std::fs::read_to_string(&old).unwrap(), "by hand");
        assert!(!ours.exists());
        std::fs::remove_dir_all(&root).unwrap();
    }
}
