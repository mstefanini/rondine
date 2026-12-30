//! The windows, and every operation on the daemon. Started by `rondine` when one
//! is needed, with a socket to it as standard input, and ended by it once idle.

use std::{
    fs::File,
    io::{BufRead as _, BufReader},
    os::{fd::AsFd as _, unix::net::UnixStream},
    sync::Arc,
    time::Duration,
};

use anyhow::{Context as _, Result};
use clap::Parser;
use futures::{StreamExt, channel::mpsc};
use gpui_kit::{
    App, AppContext as _, Bounds, Entity, KeyBinding, Pixels, QuitMode, SharedString, Size,
    TitlebarOptions, WeakEntity, WindowBounds, WindowDecorations, WindowOptions,
};
use rondine::{
    assets,
    daemon::{DEFAULT_ADDR, Daemon},
    desktop,
    i18n::t,
    ipc::{self, Command, Link, Report},
    prefs::Prefs,
    state::{AppEvent, AppState, Tab},
    theme,
    ui::{
        main_window::{self, MainWindow},
        settings::{self, SettingsWindow},
    },
};

gpui_kit::actions!(bird, [OpenSettings, CloseWindow, Quit]);

/// The windows of Rondine; start `rondine` instead
#[derive(Debug, Parser)]
#[command(name = "rondine-ui", version)]
struct Options {
    /// NetBird daemon socket
    #[arg(long, value_name = "ADDR", env = "NB_DAEMON_ADDR", default_value = DEFAULT_ADDR)]
    daemon_addr: String,
}

fn main() -> Result<()> {
    env_logger::Builder::from_env(
        env_logger::Env::default().default_filter_or("warn,rondine=info,rondine_ui=info"),
    )
    .init();
    let options = Options::parse();
    let stream = Arc::new(take_socket()?);
    let (sender, commands) = mpsc::unbounded();
    let reader = stream.clone();
    std::thread::spawn(move || {
        for line in BufReader::new(&*reader).lines().map_while(Result::ok) {
            if let Some(command) = ipc::decode(&line)
                && sender.unbounded_send(command).is_err()
            {
                return;
            }
        }
        // Dropping the sender ends the process.
    });
    let daemon = Daemon::new(&options.daemon_addr)?;
    gpui_kit::application()
        .with_assets(assets::Assets)
        .with_quit_mode(QuitMode::Explicit)
        .run(move |cx| start(daemon, Link::new(stream), commands, cx));
    Ok(())
}

/// Takes the socket off standard input, so that programs started from here,
/// such as the browser, do not inherit it and keep it open.
fn take_socket() -> Result<UnixStream> {
    let stream = UnixStream::from(std::io::stdin().as_fd().try_clone_to_owned()?);
    stream
        .peer_addr()
        .context("this program is started by `rondine`")?;
    nix::unistd::dup2_stdin(File::open("/dev/null")?)?;
    Ok(stream)
}

fn start(daemon: Daemon, link: Link, mut commands: mpsc::UnboundedReceiver<Command>, cx: &mut App) {
    gpui_kit::init(cx);
    cx.set_app_identity(desktop::id(), "Rondine");
    if let Err(err) = cx.text_system().add_fonts(assets::fonts()) {
        log::warn!("load fonts: {err}");
    }
    let prefs = Prefs::load();
    theme::apply(prefs.theme, cx);
    let state = AppState::new(daemon, link.clone(), prefs, cx);
    state.read(cx).apply_language();

    cx.bind_keys([
        KeyBinding::new("ctrl-,", OpenSettings, None),
        KeyBinding::new("ctrl-w", CloseWindow, None),
        KeyBinding::new("ctrl-q", Quit, None),
    ]);
    let target = state.clone();
    cx.on_action(move |_: &OpenSettings, cx| show_settings(&target, Tab::General, cx));
    let target = state.clone();
    cx.on_action(move |_: &Quit, cx| target.update(cx, |state, cx| state.quit(cx)));
    cx.on_action(|_: &CloseWindow, cx| {
        if let Some(window) = cx.active_window() {
            // The window is busy dispatching this very action.
            cx.defer(move |cx| {
                let _ = window.update(cx, |_, window, _| window.remove_window());
            });
        }
    });

    cx.subscribe(&state, |state, event, cx| match event {
        AppEvent::ShowMain => show_main(&state, cx),
        AppEvent::ShowSettings(tab) => show_settings(&state, *tab, cx),
    })
    .detach();

    let target = state.clone();
    cx.on_window_closed(move |cx, id| {
        target.update(cx, |state, _| {
            for slot in [&mut state.main_window, &mut state.settings_window] {
                if slot.is_some_and(|window| window.window_id() == id) {
                    *slot = None;
                }
            }
        });
    })
    .detach();

    report_actions(&state, link.clone(), cx);

    let pending = cx.new(|_| Pending::default());
    end_when_idle(&state, &pending, link, cx);
    // What waits for the state may go ahead after any change of it.
    let waiting = pending.clone();
    cx.observe(&state, move |state, cx| run_ready(&state, &waiting, cx))
        .detach();
    cx.spawn(async move |cx| {
        while let Some(command) = commands.next().await {
            cx.update(|cx| {
                pending.update(cx, |pending, _| pending.received += 1);
                if !command.acts_on_state() {
                    return run_command(&state, command, cx);
                }
                pending.update(cx, |pending, _| pending.commands.push(command));
                run_ready(&state, &pending, cx);
                let (state, pending) = (state.clone(), pending.clone());
                cx.spawn(async move |cx| {
                    cx.background_executor().timer(READY_TIMEOUT).await;
                    cx.update(|cx| run_pending(&state, &pending, cx));
                })
                .detach();
            });
        }
        // The tray process has no more use for us, or is gone.
        cx.update(|cx| cx.quit());
    })
    .detach();
}

/// How long commands wait for the daemon's state before they are tried anyway.
const READY_TIMEOUT: Duration = Duration::from_secs(3);
/// How long to stay after the last window, in case it is opened again, and for
/// requests made just before closing it to finish.
const IDLE_CHECK: Duration = Duration::from_secs(3);

/// Commands from the tray process.
#[derive(Default)]
struct Pending {
    received: u64,
    /// Those that wait for the daemon's state.
    commands: Vec<Command>,
}

fn run_ready(state: &Entity<AppState>, pending: &Entity<Pending>, cx: &mut App) {
    if state.read(cx).ready() {
        run_pending(state, pending, cx);
    }
}

fn run_pending(state: &Entity<AppState>, pending: &Entity<Pending>, cx: &mut App) {
    // Taken out first: running one changes the state, which leads back here.
    let commands = pending.update(cx, |pending, _| std::mem::take(&mut pending.commands));
    for command in commands {
        run_command(state, command, cx);
    }
}

/// Keeps the tray icon showing the operation under way.
fn report_actions(state: &Entity<AppState>, link: Link, cx: &mut App) {
    let mut reported = None;
    cx.observe(state, move |state, cx| {
        let state = state.read(cx);
        let current = (state.action, state.cancellable());
        if reported.replace(current) != Some(current) {
            let (action, cancellable) = current;
            link.send(&Report::Action {
                action,
                cancellable,
            });
        }
    })
    .detach();
}

/// GPUI keeps its graphics context, and with it the drivers, for as long as the
/// process lives. So once no window is left, the tray process may end this one.
fn end_when_idle(state: &Entity<AppState>, pending: &Entity<Pending>, link: Link, cx: &mut App) {
    let (state, pending) = (state.clone(), pending.clone());
    cx.spawn(async move |cx| {
        let mut idle_before = None;
        loop {
            cx.background_executor().timer(IDLE_CHECK).await;
            idle_before = cx.update(|cx| {
                let opening = cx.default_global::<Opening>();
                let opening = opening.main || opening.settings.is_some();
                let waiting = pending.read(cx);
                let received = waiting.received;
                let idle = !opening
                    && waiting.commands.is_empty()
                    && cx.windows().is_empty()
                    && state.read(cx).idle();
                if idle && idle_before == Some(received) {
                    link.send(&Report::Idle(received));
                }
                idle.then_some(received)
            });
        }
    })
    .detach();
}

fn run_command(state: &Entity<AppState>, command: Command, cx: &mut App) {
    match command {
        Command::Open => show_main(state, cx),
        Command::Settings => show_settings(state, Tab::General, cx),
        Command::ManageProfiles => show_settings(state, Tab::Profiles, cx),
        Command::OpenUrl(url) => cx.open_url(&url),
        Command::Connect => state.update(cx, |state, cx| state.connect(cx)),
        Command::Disconnect => state.update(cx, |state, cx| state.disconnect(cx)),
        Command::SwitchProfile(id) => {
            state.update(cx, |state, cx| state.switch_profile(id, true, cx))
        }
        Command::ExitNode(id) => state.update(cx, |state, cx| state.select_exit_node(id, cx)),
        Command::ExtendSession => state.update(cx, |state, cx| state.extend_session(cx)),
        Command::Approval(event) => state.update(cx, |state, cx| state.on_approval(&event, cx)),
        Command::Quit => state.update(cx, |state, cx| state.quit(cx)),
    }
}

fn window_options(title: SharedString, size: Size<Pixels>, cx: &App) -> WindowOptions {
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, size, cx))),
        titlebar: Some(TitlebarOptions {
            title: Some(title),
            ..Default::default()
        }),
        is_resizable: false,
        app_id: Some(desktop::id().to_string()),
        window_decorations: Some(WindowDecorations::Server),
        ..Default::default()
    }
}

/// Windows requested but not open yet, so that a second request opens no other.
#[derive(Default)]
struct Opening {
    main: bool,
    /// The tab to show, which later requests may still change.
    settings: Option<Tab>,
}
impl gpui_kit::Global for Opening {}

fn show_main(state: &Entity<AppState>, cx: &mut App) {
    if let Some(window) = state.read(cx).main_window {
        let _ = window.update(cx, |_, window, _| window.activate_window());
        return;
    }
    if std::mem::replace(&mut cx.default_global::<Opening>().main, true) {
        return;
    }
    let size = main_window::window_size(state.read(cx).advanced_view());
    let options = window_options("Rondine".into(), size, cx);
    let view_state = state.clone();
    let opening = gpui_kit::open_window(options, cx, move |window, cx| {
        cx.new(|cx| MainWindow::new(view_state, window, cx))
    });
    let state = state.clone();
    cx.spawn(async move |cx| {
        let opened = opening.await;
        cx.update(|cx| {
            cx.default_global::<Opening>().main = false;
            match opened {
                Ok((window, _)) => {
                    state.update(cx, |state, _| state.main_window = Some(window));
                }
                Err(err) => log::error!("open window: {err:#}"),
            }
        })
    })
    .detach();
}

struct SettingsHandle(WeakEntity<SettingsWindow>);
impl gpui_kit::Global for SettingsHandle {}

fn show_settings(state: &Entity<AppState>, tab: Tab, cx: &mut App) {
    if let Some(window) = state.read(cx).settings_window {
        if let Some(SettingsHandle(view)) = cx.try_global()
            && let Some(view) = view.upgrade()
        {
            view.update(cx, |view, cx| view.show_tab(tab, cx));
        }
        let _ = window.update(cx, |_, window, _| window.activate_window());
        return;
    }
    let opening = &mut cx.default_global::<Opening>().settings;
    if opening.replace(tab).is_some() {
        return;
    }
    let options = window_options(
        format!("Rondine – {}", t("profile.dropdown.settings")).into(),
        settings::window_size(),
        cx,
    );
    let view_state = state.clone();
    let opening = gpui_kit::open_window(options, cx, move |window, cx| {
        cx.new(|cx| SettingsWindow::new(view_state, tab, window, cx))
    });
    let state = state.clone();
    cx.spawn(async move |cx| {
        let opened = opening.await;
        cx.update(|cx| {
            let requested = cx.default_global::<Opening>().settings.take();
            match opened {
                Ok((window, view)) => {
                    if let Some(tab) = requested {
                        view.update(cx, |view, cx| view.show_tab(tab, cx));
                    }
                    cx.set_global(SettingsHandle(view.downgrade()));
                    state.update(cx, |state, _| state.settings_window = Some(window));
                }
                Err(err) => log::error!("open window: {err:#}"),
            }
        })
    })
    .detach();
}
