#!/bin/sh
# Builds the release files for this machine's architecture into dist/:
# a tarball laid out like a prefix (bin/, share/), a .deb and an .rpm.
# Usage: packaging/release.sh VERSION    (VERSION without the leading v)
# Needs cargo; downloads nfpm, checked against its published checksum.
set -eu

version=${1:?usage: packaging/release.sh VERSION}
nfpm_version=2.49.2
case $(uname -m) in
x86_64)
    arch=amd64 nfpm_arch=x86_64
    nfpm_sum=494554fc9105c0bcea5c5e8e6cb9b4ac155ff5b22f27501c9e9e8d8803ca1c15
    ;;
aarch64)
    arch=arm64 nfpm_arch=arm64
    nfpm_sum=c8fbda66464c76d0dff238ac6edbca5d818c14b333a10611f7dd9a492b7cefde
    ;;
*)
    echo "release.sh: unsupported architecture $(uname -m)" >&2
    exit 1
    ;;
esac

cd "$(dirname "$0")/.."
cargo build --release --locked
rm -rf dist
mkdir -p dist

# The tarball: unpack into a prefix, e.g. tar -xzf rn-*.tar.gz -C ~/.local
# --strip-components=1.
name=rn-$version-linux-$(uname -m)
make --no-print-directory install DESTDIR="$PWD/dist/$name" PREFIX= >/dev/null
for doc in README.md LICENSE config.example.toml; do
    install -Dm644 "$doc" "dist/$name/share/doc/rn/$doc"
done
tar -C dist -czf "dist/$name.tar.gz" "$name"
rm -rf "dist/$name"

nfpm=$(mktemp -d)
curl -sSfL -o "$nfpm/nfpm.tar.gz" \
    "https://github.com/goreleaser/nfpm/releases/download/v$nfpm_version/nfpm_${nfpm_version}_Linux_$nfpm_arch.tar.gz"
echo "$nfpm_sum  $nfpm/nfpm.tar.gz" | sha256sum -c --quiet
tar -C "$nfpm" -xzf "$nfpm/nfpm.tar.gz" nfpm
for packager in deb rpm; do
    VERSION=$version ARCH=$arch "$nfpm/nfpm" package --config packaging/nfpm.yaml \
        --packager "$packager" --target dist/
done
rm -rf "$nfpm"

ls -l dist
