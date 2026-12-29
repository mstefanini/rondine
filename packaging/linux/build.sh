#!/usr/bin/env bash
# Builds target/packages/Rondine-<arch>.deb and .rpm for the processor it runs on.
#
# Like the AppImage, they need at least the glibc of the system they were built on.
set -euo pipefail
cd "$(dirname "$0")/../.."

nfpm_version=2.49.2
arch=$(uname -m)
out=target/packages
case $arch in
  x86_64)
    export PACKAGE_ARCH=amd64
    nfpm_arch=x86_64
    nfpm_sha=494554fc9105c0bcea5c5e8e6cb9b4ac155ff5b22f27501c9e9e8d8803ca1c15
    ;;
  aarch64)
    export PACKAGE_ARCH=arm64
    nfpm_arch=arm64
    nfpm_sha=c8fbda66464c76d0dff238ac6edbca5d818c14b333a10611f7dd9a492b7cefde
    ;;
  *)
    echo "unsupported processor: $arch" >&2
    exit 1
    ;;
esac

stage=$out/root # also in nfpm.yaml
rm -rf "$stage"
make install DESTDIR="$PWD/$stage" PREFIX=/usr

VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n 1)
GLIBC=$(objdump -T target/release/rondine target/release/rondine-ui |
  grep -o 'GLIBC_[0-9.]*' | sort -Vu | tail -n 1 | cut -d _ -f 2)
export VERSION GLIBC

archive=$out/nfpm-$nfpm_version.tar.gz
if ! echo "$nfpm_sha  $archive" | sha256sum --check --status 2>/dev/null; then
  curl --fail --location --silent --show-error --output "$archive" \
    "https://github.com/goreleaser/nfpm/releases/download/v$nfpm_version/nfpm_${nfpm_version}_Linux_$nfpm_arch.tar.gz"
  echo "$nfpm_sha  $archive" | sha256sum --check --quiet
fi
tar -xzf "$archive" -C "$out" nfpm

for format in deb rpm; do
  "$out/nfpm" package --config packaging/linux/nfpm.yaml --packager "$format" \
    --target "$out/Rondine-$arch.$format"
done
