<div align="center">
<img src="assets/desktop/rondine.svg" width="112" alt="">

# Rondine

**An unofficial Linux desktop client for [NetBird](https://netbird.io)**

[![CI](https://github.com/mstefanini/Rondine/actions/workflows/ci.yml/badge.svg)](https://github.com/mstefanini/Rondine/actions/workflows/ci.yml)
[![Packages](https://github.com/mstefanini/Rondine/actions/workflows/packages.yml/badge.svg)](https://github.com/mstefanini/Rondine/actions/workflows/packages.yml)
[![License: BSD-3-Clause](https://img.shields.io/badge/license-BSD--3--Clause-blue)](LICENSE)

<img src="assets/screenshots/peers.png" width="720" alt="Main window: connection switch and list of peers">
</div>

NetBird connects your devices in a private WireGuard network. Its background
service does the work; Rondine is a window and tray icon to control it. It is a
native application written in Rust with [GPUI](https://gpui.rs), and follows the
layout of the official client. *Rondine* is Italian for "swallow".

> [!IMPORTANT]
> **Not a NetBird project.** Rondine is an independent project with no connection to
> NetBird GmbH, which did not make, review, sponsor or endorse it and does not support
> it. "NetBird" is a trademark of NetBird GmbH, used here only to say what Rondine works
> with. Please report problems with Rondine
> [here](https://github.com/mstefanini/Rondine/issues), not to NetBird.

> [!WARNING]
> **This is alpha software.** Expect bugs, missing features and changes between versions
> that break things. It controls your VPN connection and its settings, so don't rely on it
> where losing access would be a problem, and keep the `netbird` command at hand. It comes
> without any warranty; see the [license](LICENSE).

## Features

- Connect and disconnect, with sign-in through your browser
- Peers with online status, latency and connection details
- Network resources and exit nodes
- Multiple profiles, NetBird Cloud and self-hosted servers
- Client settings, including DNS, routing, firewall and Rosenpass
- Tray icon, notifications, light and dark themes, 16 languages

## Install

You need the NetBird service first: follow the
[NetBird installation guide](https://docs.netbird.io/how-to/installation).
Rondine is developed against version 0.85.2.

### Debian, Ubuntu, Fedora and openSUSE

Download the `.deb` or `.rpm` for your processor from the
[latest release](https://github.com/mstefanini/Rondine/releases/latest), then:

    sudo apt install ./Rondine-x86_64.deb                         # Debian 12, Ubuntu 22.04 or later
    sudo dnf install ./Rondine-x86_64.rpm                         # Fedora
    sudo zypper install --allow-unsigned-rpm ./Rondine-x86_64.rpm # openSUSE Tumbleweed

These don't update themselves: install the new file for each release.

### Arch Linux

There is a [PKGBUILD](packaging/aur/PKGBUILD) that builds the latest release. In a copy
of this repository:

    cd packaging/aur && makepkg --syncdeps --install

### Flatpak

Download the bundle for your processor from the
[latest release](https://github.com/mstefanini/Rondine/releases/latest), then:

    flatpak install --user ./Rondine-x86_64.flatpak

The sandbox brings a few limits:

- If the NetBird service starts or restarts after Rondine, restart Rondine too.
- "Launch at login" is not offered; use your desktop's autostart settings.

If you ran the AppImage or a build from source of version 0.1.0 before, Rondine may be
missing from the menu. Delete the hidden entry it left behind:

    rm ~/.local/share/applications/io.github.mstefanini.Rondine.desktop

To build the bundle yourself, install `flatpak-builder`, add the Flathub remote for your
user and run `make flatpak`. The result is in `target/flatpak`.

### AppImage

A single file that runs without installing and without the limits above. Download it
from the [latest release](https://github.com/mstefanini/Rondine/releases/latest), then:

    chmod +x Rondine-x86_64.AppImage
    ./Rondine-x86_64.AppImage

It needs glibc 2.35 or later (Ubuntu 22.04, Debian 12, Fedora 36) and a Vulkan or
OpenGL driver. Put the file where it can stay before turning on "Launch at login",
and turn that off and on again if you move it. If it can't be mounted, add
`--appimage-extract-and-run`.

To build one yourself, install what "From source" lists and `curl`, then run
`packaging/appimage/build.sh`. It will need a glibc at least as new as yours. With
`patchelf` installed, it shares its build with `make`.

### From source

You need a recent stable Rust, `make`, a C compiler, and the development files for
Wayland, XCB, xkbcommon (with X11 support), fontconfig and freetype. Running needs
a Vulkan or OpenGL driver.

    make install

That installs into `~/.local`; add `PREFIX=/usr/local` for another place, or use `make`
to only build, into `target/release`.

## Use

    rondine [--minimized] [--daemon-addr unix:///var/run/netbird.sock]

Closing the window leaves the tray icon running. **Quitting disconnects the VPN**, as in
the official client, unless "Stay Connected After Quitting" is on.

| Shortcut | Action |
| --- | --- |
| `Ctrl+,` | Settings |
| `Ctrl+W` | Close the window |
| `Ctrl+Q` | Quit |
| `Esc` | Back |

Preferences are in `~/.config/rondine/` (inside `~/.var/app/` for the Flatpak). The
selected profile and account emails are shared with the official clients in
`~/.config/netbird/`.

### SSH and VNC

Rondine doesn't manage NetBird's SSH and VNC servers; use the `netbird` command. The
same commands are in Settings → SSH & VNC.

    netbird ssh user@peer                                     # connect to a peer

    sudo netbird down && sudo netbird up --allow-server-ssh   # SSH server on
    netbird down && netbird up --allow-server-ssh=false       # SSH server off

    sudo netbird down && sudo netbird up --allow-server-vnc   # VNC server on
    netbird down && netbird up --allow-server-vnc=false       # VNC server off

`netbird down` comes first because `up` ignores new options while connected. See
NetBird's guides to [SSH](https://docs.netbird.io/manage/peers/ssh) and
[VNC](https://docs.netbird.io/manage/peers/vnc) for the access rules they also need.
While it runs, Rondine asks you to approve incoming connections when NetBird requires it.

### Differences from the official client

With lazy connections, peers have no tunnel until there is traffic. The official
client lists those under "Offline"; here they count as online, and only peers the
management server reports as offline are shown that way.

### Not implemented

SSH and VNC settings, debug bundles (use `netbird debug`), installing updates, the
first-run wizard, the session-expiry window (a notification with "Extend now" is shown
instead), and the VNC session indicator.

## How it works

Rondine is two programs, so that what is always running stays small:

| Program | Runs | Does |
| --- | --- | --- |
| `rondine` | always | tray icon, notifications, following the NetBird service |
| `rondine-ui` | only when needed | windows, sign-in, and every change to the connection or settings |

`rondine` contains no graphics code. It starts `rondine-ui` when you open a window or
choose an action in the tray menu, talks to it over a private socket, and lets it end a
few seconds after the last window is closed and all work is done. That gives back all the
memory that windows and graphics drivers need. Both talk to the NetBird service directly,
through its local socket.

### Memory use

| | Rondine | Official client |
| --- | ---: | ---: |
| In the tray, window closed | **3.7 MB** | 183 MB |
| Window open | **48 MB** | 313 MB |

This is proportional set size (PSS), which divides memory shared between processes among
them, added up over all processes of each client. The NetBird service is not included; both
clients need it.

Take the numbers as an indication: they are single measurements from December 2026 on one
computer (KDE Plasma on Wayland, AMD graphics), with release builds, version 0.85.2 of the
official client and a simulated service with 12 peers. The official client was showing its
welcome window. Results differ with the desktop, graphics driver and size of the network.

The Flatpak uses more with a window open, about 95 MB on the same kind of system. It comes
with its own graphics drivers, which it usually cannot share with other programs. Most of
that is file data that Linux can drop when memory runs short.

## Contribute

Bug reports, translation fixes and code are welcome. [CONTRIBUTING.md](CONTRIBUTING.md)
explains how to run Rondine against a mock service, so your own VPN is never touched.
Please report problems with the NetBird service itself
[to NetBird](https://github.com/netbirdio/netbird/issues).

## License

Rondine is under the [BSD 3-Clause License](LICENSE).

`proto/daemon.proto` and the translations come from NetBird, under
[its BSD 3-Clause License](LICENSE-NETBIRD). The Inter and JetBrains Mono fonts are
under the SIL Open Font License (`assets/fonts/`), and interface icons are from
[Lucide](assets/icons/LICENSE). The Rondine logo and icons are original.
