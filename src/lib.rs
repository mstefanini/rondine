//! Native client for the NetBird daemon, in two programs that share this library:
//! `rondine` stays in the tray, and `rondine-ui` runs only while it is needed.

// GPUI needs zbus without tokio and the tray needs it with; Cargo would unify them.
#[cfg(all(feature = "tray", feature = "ui"))]
compile_error!("build `rondine` and `rondine-ui` separately, each with only its own feature");

pub mod assets;
pub mod daemon;
pub mod i18n;
pub mod ipc;
pub mod model;
pub mod prefs;
pub mod proto;

#[cfg(feature = "tray")]
pub mod desktop;
#[cfg(feature = "tray")]
pub mod notify;
#[cfg(feature = "tray")]
pub mod resident;
#[cfg(feature = "tray")]
pub mod single_instance;
#[cfg(feature = "tray")]
pub mod tray;

#[cfg(feature = "ui")]
pub mod state;
#[cfg(feature = "ui")]
pub mod theme;
#[cfg(feature = "ui")]
pub mod ui;
