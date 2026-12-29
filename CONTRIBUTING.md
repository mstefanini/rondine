# Contributing to Rondine

## Report a bug

Open an [issue](https://github.com/mstefanini/Rondine/issues) with:

- what you did, what you expected and what happened
- your distribution, desktop, and whether you use Wayland or X11
- the versions shown in Settings → About, and whether you use the Flatpak
- the output of `RUST_LOG=rondine=debug rondine`

Logs can contain peer names, addresses and your email. Remove
what you don't want public. For a security problem, use "Report a vulnerability" on
the repository's Security tab instead of an issue.

## Run it without touching your VPN

`examples/mock_daemon.rs` is an in-memory NetBird service. It prints every change
Rondine asks for:

    cargo run --example mock_daemon -- /tmp/mock.sock     # or: … needs-login, … connected
    make run ARGS="--daemon-addr unix:///tmp/mock.sock"

Rondine is two programs that have to be built separately: `rondine`, the tray icon, and
`rondine-ui`, the windows, which `rondine` starts from its own directory. Type
`approval`, `session-warning` or any text into the mock to send an event.

Only one Rondine runs at a time, so quit any other copy first. The mock covers the
service only: Rondine still uses your real `~/.config`, so set `XDG_CONFIG_HOME` to an
empty directory to keep your settings and selected profile unchanged.

## Find your way around

| Path | Contents |
| --- | --- |
| `src/daemon.rs` | gRPC channel, subscriptions, error classification |
| `src/resident.rs` | the process that stays: what the tray shows, starting `rondine-ui` |
| `src/bin/rondine-ui.rs` | the window process |
| `src/ipc.rs` | messages between the two |
| `src/state.rs` | the window process's state and every operation |
| `src/model.rs` | pure logic over service messages |
| `src/prefs.rs` | files in the user's configuration directory |
| `src/tray.rs`, `src/notify.rs` | tray icon, notifications |
| `src/desktop.rs` | desktop entry, for the window icon |
| `src/ui/` | windows, dialogs, widgets |
| `assets/locales/` | translations |
| `tools/make_icons.py` | generates the logo, app icon and tray icons |
| `packaging/flatpak/` | Flatpak manifest for release bundles |
| `packaging/appimage/` | script that builds the AppImage |
| `packaging/linux/` | script that builds the `.deb` and `.rpm` |
| `packaging/aur/` | Arch Linux package |

## Send a change

For anything large, open an issue first so we can agree on the approach. Then, before
opening a pull request against `main`:

    cargo fmt
    make check

- Keep each pull request to one topic, and say how you tested it.
- Add a test for logic in `src/model.rs` and similar modules.
- Include a screenshot for visible changes, taken against the mock service.
- Every text in the interface needs a key in `assets/locales/en.json`. Other languages
  fall back to English.
- If you used AI tools, say for which parts, and review the result yourself.

Contributions are accepted under the project's [BSD 3-Clause License](LICENSE).
