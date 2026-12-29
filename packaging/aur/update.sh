#!/usr/bin/env bash
# Points PKGBUILD at a published tag and writes .SRCINFO, ready for the AUR.
# Needs makepkg. For example: packaging/aur/update.sh 0.2.0
set -euo pipefail
version=${1:?usage: update.sh <version>}
cd "$(dirname "$0")"

url=https://github.com/mstefanini/rondine/archive/refs/tags/$version.tar.gz
archive=$(mktemp)
trap 'rm -f "$archive"' EXIT
curl --fail --location --silent --show-error --output "$archive" "$url"
sum=$(sha256sum "$archive" | cut -d ' ' -f 1)

sed -i -e "s/^pkgver=.*/pkgver=$version/" -e "s/^pkgrel=.*/pkgrel=1/" \
  -e "s/^sha256sums=.*/sha256sums=($sum)/" PKGBUILD
makepkg --printsrcinfo > .SRCINFO
