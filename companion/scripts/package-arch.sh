#!/usr/bin/env bash
# Builds CupStream's pacman repository from a release's Debian package, in
# an Arch Linux container (as root; makepkg runs as another user):
#
#   package-arch.sh <deb> <version> <output dir>
#
# Signs the package and the database with the key whose fingerprint is in
# $PACKAGES_KEY, which must be in gpg's keyring.
set -euo pipefail

deb=$(realpath "$1") version=$2 out=$3
: "${PACKAGES_KEY:?the fingerprint of the signing key}"
here=$(dirname "$(realpath "$0")")

build=$(mktemp -d)
cp "$here/../packaging/arch/PKGBUILD" "$build/"
cp "$deb" "$build/cupstream_amd64.deb"
sed -i "s/^pkgver=.*/pkgver=$version/" "$build/PKGBUILD"
id builder >/dev/null 2>&1 || useradd --create-home builder
chown -R builder "$build"
# Only repackages files: the dependencies need not be installed.
su builder -c "cd '$build' && makepkg --nodeps --noconfirm"

mkdir -p "$out/x86_64"
cp "$build"/cupstream-*.pkg.tar.zst "$out/x86_64/"
cd "$out/x86_64"
for pkg in *.pkg.tar.zst; do
	gpg --batch --yes --local-user "$PACKAGES_KEY" --detach-sign "$pkg"
done
repo-add --sign --key "$PACKAGES_KEY" cupstream.db.tar.gz ./*.pkg.tar.zst
