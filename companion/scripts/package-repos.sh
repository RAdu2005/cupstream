#!/usr/bin/env bash
# Builds the site that serves CupStream's Linux repositories, from one
# release's packages: a flat apt repository, a dnf repository and the pacman
# repository the release workflow built in an Arch container. The site is
# made anew for every release and holds only that release, so there is
# nothing to keep between releases (docs/desktop-app.md).
#
#   package-repos.sh <deb> <rpm> <pacman repo dir> <output dir>
#
# Signs with the key whose fingerprint is in $PACKAGES_KEY, which must be in
# gpg's keyring; the rpm is signed in place.
set -euo pipefail

deb=$1 rpm=$2 arch=$3 out=$4
: "${PACKAGES_KEY:?the fingerprint of the signing key}"
sign=(gpg --batch --yes --local-user "$PACKAGES_KEY")

mkdir -p "$out/apt" "$out/rpm" "$out/arch"
gpg --armor --export "$PACKAGES_KEY" >"$out/cupstream.asc"

# apt: a flat repository ("Suites: ./" in packaging/apt/cupstream.sources).
cp "$deb" "$out/apt/"
(
	cd "$out/apt"
	apt-ftparchive packages . >Packages
	gzip -9k Packages
	apt-ftparchive -o APT::FTPArchive::Release::Origin=CupStream release . >Release
	"${sign[@]}" --clearsign -o InRelease Release
	"${sign[@]}" --armor --detach-sign -o Release.gpg Release
)

# dnf: the package and the metadata are both signed (gpgcheck and
# repo_gpgcheck in packaging/rpm/cupstream.repo).
rpmsign --define "_gpg_name $PACKAGES_KEY" --define "__gpg $(command -v gpg)" --addsign "$rpm"
cp "$rpm" "$out/rpm/"
createrepo_c --quiet "$out/rpm"
"${sign[@]}" --armor --detach-sign -o "$out/rpm/repodata/repomd.xml.asc" "$out/rpm/repodata/repomd.xml"

# pacman: signed already. Pages serves no symbolic links: repo-add's
# cupstream.db -> cupstream.db.tar.gz become copies.
cp -r "$arch/." "$out/arch/"
find "$out/arch" -type l -exec sh -c 'cp --remove-destination "$(readlink -f "$1")" "$1"' _ {} \;

cat >"$out/index.html" <<'HTML'
<!doctype html>
<meta charset="utf-8">
<title>CupStream packages</title>
<p>The package repositories of the <a href="https://cupstream.larp.love">CupStream</a> app for Linux.
Get the app from the website: <em>Go live</em>, then <em>CupStream app</em>.</p>
HTML
