//! The process that stays: tray icon, notifications, and starting `rondine-ui`.

use anyhow::Result;
use clap::Parser;
use rondine::{
    daemon::DEFAULT_ADDR,
    resident,
    single_instance::{self, Instance},
};

/// Unofficial Linux desktop client for NetBird
#[derive(Debug, Parser)]
#[command(name = "rondine", version)]
struct Options {
    /// NetBird daemon socket
    #[arg(long, value_name = "ADDR", env = "NB_DAEMON_ADDR", default_value = DEFAULT_ADDR)]
    daemon_addr: String,
    /// Start in the tray without opening a window
    #[arg(long)]
    minimized: bool,
}

fn main() -> Result<()> {
    // The AppImage starts us through a link, and system monitors would show its
    // name, AppRun. Only cosmetic, so failing is fine.
    let _ = std::fs::write("/proc/self/comm", "rondine");
    resident::tune_allocator();
    env_logger::Builder::from_env(
        env_logger::Env::default().default_filter_or("warn,rondine=info"),
    )
    .init();
    let options = Options::parse();
    let Instance::Primary(launches) = single_instance::acquire() else {
        return Ok(());
    };
    // One thread is plenty: everything here waits for somebody else.
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(resident::run(
            options.daemon_addr,
            options.minimized,
            launches,
        ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_options() {
        use clap::CommandFactory as _;
        Options::command().debug_assert();
        for args in [
            &["rondine", "--minimized", "--daemon-addr", "unix:///x"][..],
            &["rondine", "--daemon-addr=unix:///x", "--minimized"],
        ] {
            let options = Options::try_parse_from(args).unwrap();
            assert!(options.minimized);
            assert_eq!(options.daemon_addr, "unix:///x");
        }
        assert!(Options::try_parse_from(["rondine", "--unknown"]).is_err());
    }
}
