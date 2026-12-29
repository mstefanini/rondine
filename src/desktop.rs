//! Wayland windows have no icon of their own: desktops look up the desktop entry
//! named like the window. Without a package that installed one, as with an
//! AppImage or a build from source, we provide it.

use std::path::{Path, PathBuf};

use anyhow::Result;

use crate::prefs::{self, DESKTOP_ID};

const ICON: &[u8] = include_bytes!("../assets/desktop/rondine.svg");
/// Tells our entry from one that somebody installed.
const MARK: &str = "X-Rondine-Generated=true";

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

/// Not shown among the applications: it is only there to be looked up.
///
/// The icon is a path because a running Plasma doesn't notice new folders in an
/// icon theme, and we may just have created the one it is in.
fn entry(exec: &str, icon: &Path) -> String {
    let icon = icon.display();
    format!(
        "[Desktop Entry]\nType=Application\nName=Rondine\nComment=Desktop client for NetBird\n\
         Exec={exec}\nIcon={icon}\nTerminal=false\nNoDisplay=true\n\
         StartupWMClass={DESKTOP_ID}\n{MARK}\n"
    )
}

fn register_in(home: &Path, system: &[PathBuf], exec: &str) -> Result<()> {
    let name = Path::new("applications").join(format!("{DESKTOP_ID}.desktop"));
    let ours = home.join(&name);
    let icon = home.join(format!("icons/hicolor/scalable/apps/{DESKTOP_ID}.svg"));
    let current = std::fs::read_to_string(&ours).ok();
    if current.as_ref().is_some_and(|text| !text.contains(MARK)) {
        return Ok(());
    }
    if system
        .iter()
        .any(|dir| dir != home && dir.join(&name).exists())
    {
        // Ours would take precedence and hide the installed one.
        if current.is_some() {
            std::fs::remove_file(&ours)?;
            let _ = std::fs::remove_file(&icon);
        }
        return Ok(());
    }
    if !icon.exists() {
        prefs::write_private(&icon, ICON)?;
    }
    let entry = entry(exec, &icon);
    if current.as_deref() != Some(entry.as_str()) {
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
        let name = format!("applications/{DESKTOP_ID}.desktop");
        let register = |exec| register_in(&home, std::slice::from_ref(&system), exec);
        let read = || std::fs::read_to_string(home.join(&name));

        register("a").unwrap();
        assert!(read().unwrap().contains("Exec=a\n"));
        let icon = format!("icons/hicolor/scalable/apps/{DESKTOP_ID}.svg");
        let icon = home.join(icon);
        assert!(icon.exists());
        assert!(
            read()
                .unwrap()
                .contains(&format!("Icon={}\n", icon.display()))
        );
        // The program was moved.
        register("b").unwrap();
        assert!(read().unwrap().contains("Exec=b\n"));

        std::fs::create_dir_all(system.join("applications")).unwrap();
        std::fs::write(system.join(&name), "installed").unwrap();
        register("b").unwrap();
        assert!(read().is_err());

        std::fs::write(home.join(&name), "by hand").unwrap();
        register("b").unwrap();
        assert_eq!(read().unwrap(), "by hand");
        std::fs::remove_dir_all(&root).unwrap();
    }
}
