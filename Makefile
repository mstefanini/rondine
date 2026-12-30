# Rondine is two programs that Cargo has to build separately; see src/lib.rs.

UI := --no-default-features --features ui
PREFIX ?= $(HOME)/.local
APP_ID := io.github.mstefanini.Rondine

.PHONY: build debug run check install install-files appimage packages flatpak

# Optimised, in target/release
build:
	cargo build --release --locked --bin rondine
	cargo build --release --locked --bin rondine-ui $(UI)

# Quick to build, in target/debug
debug:
	cargo build --bin rondine
	cargo build --bin rondine-ui $(UI)

# For example: make run ARGS="--daemon-addr unix:///tmp/mock.sock"
run: debug
	target/debug/rondine $(ARGS)

# What CI checks
check:
	cargo fmt --check
	cargo clippy --locked --all-targets -- -D warnings
	cargo test --locked
	cargo clippy --locked --all-targets $(UI) -- -D warnings
	cargo test --locked $(UI)

install: build
	$(MAKE) install-files

# Without building first, for packages. The desktop entry gets the full path, because
# desktops often don't look for programs in ~/.local/bin.
SHARE = $(DESTDIR)$(PREFIX)/share
install-files:
	install -Dm755 target/release/rondine target/release/rondine-ui -t $(DESTDIR)$(PREFIX)/bin
	install -Dm644 assets/desktop/$(APP_ID).desktop -t $(SHARE)/applications
	sed -i 's|^Exec=rondine$$|Exec=$(PREFIX)/bin/rondine|' $(SHARE)/applications/$(APP_ID).desktop
	install -Dm644 assets/desktop/$(APP_ID).metainfo.xml -t $(SHARE)/metainfo
	install -Dm644 assets/desktop/rondine.png $(SHARE)/icons/hicolor/256x256/apps/$(APP_ID).png
	install -Dm644 assets/desktop/rondine.svg $(SHARE)/icons/hicolor/scalable/apps/$(APP_ID).svg
	install -Dm644 LICENSE LICENSE-NETBIRD assets/fonts/LICENSE-* -t $(SHARE)/licenses/rondine
	install -Dm644 assets/icons/LICENSE $(SHARE)/licenses/rondine/LICENSE-Lucide

# target/appimage/Rondine-<arch>.AppImage
appimage:
	packaging/appimage/build.sh

# target/packages/Rondine-<arch>.deb and .rpm
packages:
	packaging/linux/build.sh

# target/flatpak/Rondine-<arch>.flatpak; needs flatpak-builder and the Flathub remote
ARCH := $(shell uname -m)
flatpak:
	flatpak-builder --user --install-deps-from=flathub --force-clean --default-branch=stable \
		--state-dir=target/flatpak/state --repo=target/flatpak/repo \
		target/flatpak/build packaging/flatpak/$(APP_ID).yml
	flatpak build-bundle --arch=$(ARCH) \
		--runtime-repo=https://dl.flathub.org/repo/flathub.flatpakrepo \
		target/flatpak/repo target/flatpak/Rondine-$(ARCH).flatpak $(APP_ID) stable
