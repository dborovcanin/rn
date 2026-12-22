#!/bin/sh
# Brings the AUR packages rn-launcher and rn-launcher-bin up to a release.
# Usage: packaging/aur/publish.sh [--no-push] VERSION    (without the leading v)
#
# The release has to exist: the checksums come from its files. The PKGBUILDs
# here are rewritten to match what the AUR gets; --no-push stops after that.
# A version the AUR already has gets its pkgrel raised if its packaging
# changed, as AUR helpers only see an update when the version string grows.
# AUR_SSH_KEY names the key to push with, if not one ssh finds by itself.
# Needs base-devel, pacman-contrib and git; makepkg refuses to run as root.
set -eu

die() {
    echo "publish.sh: $*" >&2
    exit 1
}

push=yes
if [ "${1-}" = --no-push ]; then
    push=no
    shift
fi
version=${1:?usage: packaging/aur/publish.sh [--no-push] VERSION}

aur=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
declared=$(sed -n 's/^version *= *"\(.*\)"/\1/p' "$aur/../../Cargo.toml" | head -n 1)
[ "$declared" = "$version" ] || die "Cargo.toml says $declared, not $version"

# The AUR's host keys are pinned in the repository, not accepted on sight.
GIT_SSH_COMMAND="ssh -o UserKnownHostsFile='$aur/known_hosts' -o StrictHostKeyChecking=yes"
if [ -n "${AUR_SSH_KEY-}" ]; then
    GIT_SSH_COMMAND="$GIT_SSH_COMMAND -i '$AUR_SSH_KEY' -o IdentitiesOnly=yes"
fi
export GIT_SSH_COMMAND

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
# Fresh downloads, whatever makepkg.conf says about keeping sources.
export SRCDEST="$work/sources"
mkdir "$SRCDEST"
curl -fsSL -o "$work/SHA256SUMS" \
    "https://github.com/dborovcanin/rn/releases/download/v$version/SHA256SUMS" ||
    die "no release v$version with a SHA256SUMS"

# Both are prepared before either is pushed, so a failure publishes nothing.
for pkg in rn-launcher rn-launcher-bin; do
    # A package the AUR does not have yet clones as an empty repository.
    git clone --quiet "https://aur.archlinux.org/$pkg.git" "$work/$pkg"
    cd "$work/$pkg"

    pkgrel=1
    if [ -f .SRCINFO ] && grep -qxF "	pkgver = $version" .SRCINFO; then
        pkgrel=$(sed -n 's/^\tpkgrel = //p' .SRCINFO)
    fi
    sed -e "s/^pkgver=.*/pkgver=$version/" -e "s/^pkgrel=.*/pkgrel=$pkgrel/" \
        "$aur/$pkg/PKGBUILD" >PKGBUILD
    updpkgsums
    if [ -f .SRCINFO ] && grep -qxF "	pkgver = $version" .SRCINFO &&
        ! git diff --quiet -- PKGBUILD; then
        pkgrel=$((pkgrel + 1))
        sed -i "s/^pkgrel=.*/pkgrel=$pkgrel/" PKGBUILD
    fi
    makepkg --printsrcinfo >.SRCINFO

    ! grep -q 'sha256sums.* = SKIP' .SRCINFO || die "$pkg still has a SKIP checksum"
    # The binaries must be the ones the release lists.
    for sum in $(sed -n 's/^\tsha256sums_.* = //p' .SRCINFO); do
        grep -q "^$sum  rn-$version-linux-" "$work/SHA256SUMS" ||
            die "$pkg: checksum $sum is not in the release's SHA256SUMS"
    done

    cp PKGBUILD .SRCINFO "$aur/$pkg/"
    echo "$pkg $version-$pkgrel prepared"
done

[ "$push" = yes ] || exit 0

for pkg in rn-launcher rn-launcher-bin; do
    cd "$work/$pkg"
    git add PKGBUILD .SRCINFO
    if git diff --cached --quiet; then
        echo "$pkg is already up to date on the AUR"
        continue
    fi
    git commit --quiet -m "Update to $(sed -n 's/^pkgver=//p' PKGBUILD)-$(sed -n 's/^pkgrel=//p' PKGBUILD)"
    # The AUR only takes master, whatever the clone's branch is called.
    git push --quiet "ssh://aur@aur.archlinux.org/$pkg.git" HEAD:master
    echo "$pkg pushed to the AUR"
done
