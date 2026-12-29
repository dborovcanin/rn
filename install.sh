#!/bin/sh
# Installs rn from its latest release:
#
#   curl -fsSL https://raw.githubusercontent.com/dborovcanin/rn/main/install.sh | sh
#
# The .deb on Debian and Ubuntu, the .rpm on Fedora, and the tarball into
# ~/.local anywhere else. Arch Linux has rn in the AUR. Options, after
# `| sh -s --`:
#
#   --version X   that release, not the latest
#   --tarball     the tarball, also where there is a package: no root needed
#   --prefix DIR  where the tarball goes, in place of ~/.local
set -eu

repo=https://github.com/dborovcanin/rn
# What the released binaries need (they are built on Debian 13).
glibc_needed=2.39

say() {
    echo "rn: $*"
}

die() {
    echo "install.sh: $*" >&2
    exit 1
}

have() {
    command -v "$1" >/dev/null 2>&1
}

as_root() {
    if [ "$(id -u)" = 0 ]; then
        "$@"
    elif have sudo; then
        sudo "$@"
    elif have doas; then
        doas "$@"
    else
        die "needs root for: $*
Run it as root, or install the tarball with --tarball."
    fi
}

# Whether version $1 is $2 or later.
at_least() {
    [ "$(printf '%s\n%s\n' "$2" "$1" | sort -V | head -n 1)" = "$2" ]
}

check_glibc() {
    glibc=$(getconf GNU_LIBC_VERSION 2>/dev/null | sed 's/^glibc //') || true
    [ -n "$glibc" ] ||
        die "the released binaries need glibc, which this system does not use.
Build rn from source: $repo#building"
    at_least "$glibc" "$glibc_needed" ||
        die "the released binaries need glibc $glibc_needed, this system has $glibc.
Debian 13, Ubuntu 25.10, current Fedora and later work."
}

# Downloads $1 of the release into $work and checks it.
download() {
    say "downloading $1"
    curl -fsSL -o "$work/$1" "$repo/releases/download/v$version/$1" ||
        die "cannot download $1 of v$version"
    curl -fsSL -o "$work/SHA256SUMS" "$repo/releases/download/v$version/SHA256SUMS" ||
        die "cannot download the checksums of v$version"
    sum=$(sed -n "s/^\([0-9a-f]\{64\}\)  $1\$/\1/p" "$work/SHA256SUMS")
    [ -n "$sum" ] || die "v$version has no checksum for $1"
    echo "$sum  $work/$1" | sha256sum -c - >/dev/null 2>&1 ||
        die "$1 does not match its checksum"
}

install_deb() {
    case $machine in
    x86_64) deb=rn_${version}_amd64.deb ;;
    aarch64) deb=rn_${version}_arm64.deb ;;
    esac
    download "$deb"
    as_root apt-get update -qq || say "the package lists could not be updated"
    as_root env DEBIAN_FRONTEND=noninteractive apt-get install -y "$work/$deb" ||
        die "apt could not install $deb.
If gtk4-layer-shell is missing: Debian has it from 13, Ubuntu from 25.10."
    bin=/usr/bin
}

install_rpm() {
    rpm=rn-$version-1.$machine.rpm
    download "$rpm"
    # An image-based Fedora takes packages at the next boot.
    if [ -e /run/ostree-booted ]; then
        as_root rpm-ostree install "$work/$rpm" || die "rpm-ostree could not install $rpm"
        say "installed $version; restart the system to use it"
        exit 0
    fi
    as_root dnf install -y "$work/$rpm" ||
        die "dnf could not install $rpm.
If gtk4-layer-shell is missing: Fedora has it, RHEL and its rebuilds only in EPEL."
    bin=/usr/bin
}

install_tarball() {
    name=rn-$version-linux-$machine
    download "$name.tar.gz"
    # Unpacked aside first: the prefix gets all of it or nothing.
    tar -xzf "$work/$name.tar.gz" -C "$work"
    mkdir -p "$prefix" 2>/dev/null && [ -w "$prefix" ] || die "cannot write to $prefix"
    # A binary in use cannot be written to, only replaced.
    cp -R --remove-destination "$work/$name/." "$prefix/"
    bin=$prefix/bin

    # What ldd does, which not every system has: list the libraries, not run.
    missing=$(LD_TRACE_LOADED_OBJECTS=1 "$bin/rn-daemon" 2>/dev/null | sed -n 's/^[[:space:]]*\(.*\) => not found.*/\1 /p' | tr -d '\n')
    have wl-copy || missing="${missing}wl-clipboard"
    [ -n "$missing" ] || return 0
    say "still missing: $missing"
    if [ "$1" = suse ]; then
        say "install with: sudo zypper install libgtk-4-1 libgtk4-layer-shell0 wl-clipboard xdg-utils"
    elif [ "$1" = void ]; then
        say "install with: sudo xbps-install -S gtk4 gtk4-layer-shell wl-clipboard xdg-utils"
    else
        say "install GTK 4.12 or later, gtk4-layer-shell and wl-clipboard with your package manager"
    fi
}

# A daemon still running is the old version's.
restart_daemon() {
    [ "$(id -u)" != 0 ] && have pgrep || return 0
    pgrep -u "$(id -u)" -x rn-daemon >/dev/null || return 0
    "$bin/rn" quit >/dev/null 2>&1 || true
    for _ in 1 2 3 4 5 6 7 8 9 10; do
        pgrep -u "$(id -u)" -x rn-daemon >/dev/null || break
        sleep 0.3
    done
    # Without the session's display it starts with the next key instead.
    if [ -n "${WAYLAND_DISPLAY-}" ] && have setsid; then
        setsid "$bin/rn-daemon" >/dev/null 2>&1 </dev/null &
        say "daemon restarted"
    fi
}

main() {
    version='' tarball='' prefix=${HOME:?}/.local
    while [ $# -gt 0 ]; do
        case $1 in
        --version)
            [ -n "${2-}" ] || die "--version needs a release, such as 0.9.6"
            version=${2#v}
            shift
            ;;
        --prefix)
            [ -n "${2-}" ] || die "--prefix needs a directory"
            prefix=$2
            tarball=yes
            shift
            ;;
        --tarball) tarball=yes ;;
        *) die "unknown option $1" ;;
        esac
        shift
    done
    case $prefix in
    /*) ;;
    *) prefix=$PWD/$prefix ;;
    esac

    [ "$(uname -s)" = Linux ] || die "rn runs on Linux only"
    machine=$(uname -m)
    case $machine in
    x86_64 | aarch64) ;;
    arm64) machine=aarch64 ;;
    *) die "there is no release for $machine; build it from source: $repo#building" ;;
    esac
    for tool in curl tar sha256sum; do
        have "$tool" || die "needs $tool"
    done

    # Every distribution this one says it is like, itself first.
    # shellcheck source=/dev/null
    distro=$(. /etc/os-release 2>/dev/null && echo "${ID-} ${ID_LIKE-}") || distro=
    if [ -z "$tarball" ]; then
        case " $distro " in
        *" arch "*)
            die "on Arch Linux rn is in the AUR: yay -S rn-launcher-bin"
            ;;
        *" nixos "*) die "NixOS does not run other systems' binaries; build rn from source" ;;
        esac
    fi
    check_glibc

    if [ -z "$version" ]; then
        # Where "latest" leads to: .../releases/tag/v0.9.6
        latest=$(curl -fsSLI -o /dev/null -w '%{url_effective}' "$repo/releases/latest") ||
            die "cannot reach $repo"
        version=${latest##*/v}
    fi
    case $version in
    [0-9]*) ;;
    *) die "no release found: $version" ;;
    esac

    work=$(mktemp -d)
    trap 'rm -rf "$work"' EXIT
    trap 'exit 1' HUP INT TERM
    # apt reads the package as a user of its own.
    chmod 755 "$work"

    case "$tarball $distro " in
    yes*) install_tarball other ;;
    *" debian "* | *" ubuntu "*) install_deb ;;
    *" fedora "* | *" rhel "*) install_rpm ;;
    *suse*) install_tarball suse ;;
    *" void "*) install_tarball void ;;
    *) install_tarball other ;;
    esac

    restart_daemon
    say "installed $version in $bin"
    # Not there, or another copy comes first.
    found=$(command -v rn || true)
    if [ -z "$found" ]; then
        say "$bin is not on PATH"
    elif [ "$(readlink -f "$found")" != "$(readlink -f "$bin/rn")" ]; then
        say "note: \`rn\` runs $found, not this one"
    fi
    say "bind a key to \`rn toggle\`: $repo#usage"
}

# Last, so that a download cut short runs nothing.
main "$@"
