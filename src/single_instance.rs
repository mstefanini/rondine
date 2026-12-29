//! A second launch raises the running instance instead of starting another tray icon.

use std::{
    io::Write,
    os::unix::net::{UnixListener, UnixStream},
    path::PathBuf,
};

use tokio::io::AsyncReadExt as _;

fn socket_path() -> Option<PathBuf> {
    let mut dir = PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR")?);
    // The only part of it that instances of a Flatpak share.
    if let Some(id) = std::env::var_os("FLATPAK_ID") {
        dir.extend(["app".as_ref(), id.as_os_str()]);
    }
    Some(dir.join("rondine.sock"))
}

pub enum Instance {
    /// We are the only one, listening for later launches if that is possible.
    Primary(Option<UnixListener>),
    /// Another instance is running and was asked to show itself.
    Secondary,
}

pub fn acquire() -> Instance {
    let Some(path) = socket_path() else {
        return Instance::Primary(None);
    };
    if let Ok(mut stream) = UnixStream::connect(&path)
        && stream.write_all(b"show").is_ok()
    {
        return Instance::Secondary;
    }
    // Nobody answered, so a leftover socket belongs to a dead instance.
    let _ = std::fs::remove_file(&path);
    Instance::Primary(
        UnixListener::bind(&path)
            .inspect_err(|err| log::warn!("single-instance socket: {err}"))
            .ok(),
    )
}

/// Calls `on_launch` for every later launch.
pub async fn watch(listener: UnixListener, on_launch: impl Fn()) -> std::io::Result<()> {
    listener.set_nonblocking(true)?;
    let listener = tokio::net::UnixListener::from_std(listener)?;
    loop {
        let (stream, _) = listener.accept().await?;
        let mut request = String::new();
        // Whoever connects without saying anything must not block the others.
        let read = async { stream.take(16).read_to_string(&mut request).await };
        let _ = tokio::time::timeout(std::time::Duration::from_secs(1), read).await;
        if request == "show" {
            on_launch();
        }
    }
}
