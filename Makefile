# Rondine is two programs that Cargo has to build separately; see src/lib.rs.

UI := --no-default-features --features ui
PREFIX ?= $(HOME)/.local
APP_ID := io.github.mstefanini.Rondine

.PHONY: build debug run check install appimage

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
	install -Dm755 target/release/rondine target/release/rondine-ui -t $(DESTDIR)$(PREFIX)/bin
	install -Dm644 assets/desktop/$(APP_ID).desktop -t $(DESTDIR)$(PREFIX)/share/applications
	install -Dm644 assets/desktop/rondine.svg $(DESTDIR)$(PREFIX)/share/icons/hicolor/scalable/apps/$(APP_ID).svg

# target/appimage/Rondine-<arch>.AppImage
appimage:
	packaging/appimage/build.sh
