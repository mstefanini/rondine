#!/usr/bin/env bash
# Builds target/appimage/Rondine-<arch>.AppImage for the processor it runs on.
#
# The result needs at least the glibc of the system it was built on, so releases
# are built on an old one. See .github/workflows/packages.yml.
set -euo pipefail
cd "$(dirname "$0")/../.."

app_id=io.github.mstefanini.Rondine
arch=$(uname -m)
out=target/appimage
appdir=$out/AppDir
image=$out/Rondine-$arch.AppImage

# appimagetool 1.9.1 and type2-runtime 20251108
case $arch in
  x86_64)
    tool_sha=ed4ce84f0d9caff66f50bcca6ff6f35aae54ce8135408b3fa33abfc3cb384eb0
    runtime_sha=2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d
    ;;
  aarch64)
    tool_sha=f0837e7448a0c1e4e650a93bb3e85802546e60654ef287576f46c71c126a9158
    runtime_sha=00cbdfcf917cc6c0ff6d3347d59e0ca1f7f45a6df1a428a0d6d8a78664d87444
    ;;
  *)
    echo "unsupported processor: $arch" >&2
    exit 1
    ;;
esac

# fetch <url> <sha256> <file>
fetch() {
  if ! echo "$2  $3" | sha256sum --check --status 2>/dev/null; then
    curl --fail --location --silent --show-error --output "$3" "$1"
    echo "$2  $3" | sha256sum --check --quiet
  fi
}

# DT_RPATH rather than LD_LIBRARY_PATH, which would leak into the browser and
# other programs Rondine starts; and rather than DT_RUNPATH, which the bundled
# libraries would not use to find each other.
#
# patchelf sets it in a copy, so that the other packages can use the same build.
# Without patchelf, rondine-ui is linked for the AppImage alone.
rpath='$ORIGIN/../lib'
rm -rf "$appdir"
if command -v patchelf >/dev/null; then
  make build
  install -Dm755 target/release/rondine target/release/rondine-ui -t "$appdir/usr/bin"
  patchelf --force-rpath --set-rpath "$rpath" "$appdir/usr/bin/rondine-ui"
else
  cargo build --release --locked --bin rondine
  cargo rustc --release --locked --bin rondine-ui --no-default-features --features ui -- \
    -C link-arg="-Wl,--disable-new-dtags,-rpath,$rpath"
  install -Dm755 target/release/rondine target/release/rondine-ui -t "$appdir/usr/bin"
fi
install -Dm644 "assets/desktop/$app_id.desktop" -t "$appdir/usr/share/applications"
install -Dm644 "assets/desktop/$app_id.metainfo.xml" \
  "$appdir/usr/share/metainfo/$app_id.appdata.xml"
install -Dm644 assets/desktop/rondine.png \
  "$appdir/usr/share/icons/hicolor/256x256/apps/$app_id.png"
install -Dm644 assets/desktop/rondine.svg \
  "$appdir/usr/share/icons/hicolor/scalable/apps/$app_id.svg"
licenses=$appdir/usr/share/licenses/$app_id
install -Dm644 LICENSE LICENSE-NETBIRD assets/fonts/LICENSE-* -t "$licenses"
install -Dm644 assets/icons/LICENSE "$licenses/LICENSE-Lucide"

# Only what a desktop may lack. libxcb, Wayland and the graphics drivers have to
# come from the host.
for library in libxkbcommon.so.0 libxkbcommon-x11.so.0 libxcb-xkb.so.1; do
  path=$(ldd target/release/rondine-ui | awk -v name="$library" '$1 == name { print $3 }')
  if [ ! -f "$path" ]; then
    echo "$library not found" >&2
    exit 1
  fi
  install -Dm644 "$path" "$appdir/usr/lib/$library"
done
# The loader has to pick the bundled ones over those of the system.
if ! ldd "$appdir/usr/bin/rondine-ui" | grep -q 'libxkbcommon.so.0 => .*/usr/bin/../lib/'; then
  echo "rondine-ui does not use the bundled libraries" >&2
  exit 1
fi
# Their notices, where Debian and Arch keep them.
for notice in /usr/share/doc/libx{kbcommon0,kbcommon-x11-0,cb-xkb1}/copyright \
  /usr/share/licenses/libx{kbcommon,cb}/*; do
  if [ -f "$notice" ]; then
    install -Dm644 "$notice" "$licenses/$(basename "$(dirname "$notice")")"
  fi
done

ln -s usr/bin/rondine "$appdir/AppRun"
ln -s "usr/share/applications/$app_id.desktop" "$appdir/$app_id.desktop"
ln -s "usr/share/icons/hicolor/256x256/apps/$app_id.png" "$appdir/$app_id.png"
ln -s "$app_id.png" "$appdir/.DirIcon"

releases=https://github.com/AppImage
fetch "$releases/appimagetool/releases/download/1.9.1/appimagetool-$arch.AppImage" \
  "$tool_sha" "$out/appimagetool"
fetch "$releases/type2-runtime/releases/download/20251108/runtime-$arch" \
  "$runtime_sha" "$out/runtime"
chmod +x "$out/appimagetool"

# Containers and some systems cannot mount AppImages, so these unpack instead.
# CI validates the metainfo.
ARCH=$arch "$out/appimagetool" --appimage-extract-and-run --no-appstream \
  --runtime-file "$out/runtime" "$appdir" "$image"
"$image" --appimage-extract-and-run --version
echo "$image"
