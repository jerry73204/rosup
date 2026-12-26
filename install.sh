#!/bin/sh
# Install the rosup binary from its GitHub release.
#
#   curl -fsSL https://raw.githubusercontent.com/jerry73204/rosup/main/install.sh | sh
#
# Environment:
#   ROSUP_VERSION      release to install, e.g. 0.3.2, or nightly for the
#                      latest build of main (default: latest release)
#   ROSUP_INSTALL_DIR  where to put the binary (default: ~/.local/bin)
#
# No root needed. The binary is checked against the release's SHA-256 file.
set -eu

REPO="jerry73204/rosup"
INSTALL_DIR="${ROSUP_INSTALL_DIR:-$HOME/.local/bin}"

say() { printf '%s\n' "$*"; }
die() { printf 'rosup install: %s\n' "$*" >&2; exit 1; }

case "$(uname -s)" in
    Linux) ;;
    *) die "prebuilt binaries are for Linux only; on other systems run: cargo install rosup --locked" ;;
esac

case "$(uname -m)" in
    x86_64 | amd64) target="x86_64-unknown-linux-gnu" ;;
    aarch64 | arm64) target="aarch64-unknown-linux-gnu" ;;
    *) die "no prebuilt binary for $(uname -m); run: cargo install rosup --locked" ;;
esac

if command -v curl >/dev/null 2>&1; then
    fetch() { curl -fsSL -o "$2" "$1"; }
elif command -v wget >/dev/null 2>&1; then
    fetch() { wget -q -O "$2" "$1"; }
else
    die "needs curl or wget"
fi

if [ "${ROSUP_VERSION:-}" = nightly ]; then
    base="https://github.com/$REPO/releases/download/nightly"
elif [ -n "${ROSUP_VERSION:-}" ]; then
    base="https://github.com/$REPO/releases/download/rosup%40${ROSUP_VERSION#v}"
else
    base="https://github.com/$REPO/releases/latest/download"
fi
asset="rosup-$target.tar.gz"

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT INT TERM

say "Downloading $asset ..."
fetch "$base/$asset" "$tmp/$asset" || die "download failed: $base/$asset"
fetch "$base/$asset.sha256" "$tmp/$asset.sha256" || die "download failed: $base/$asset.sha256"

expected="$(cut -d ' ' -f 1 "$tmp/$asset.sha256")"
if command -v sha256sum >/dev/null 2>&1; then
    actual="$(sha256sum "$tmp/$asset" | cut -d ' ' -f 1)"
else
    actual="$(shasum -a 256 "$tmp/$asset" | cut -d ' ' -f 1)"
fi
[ "$expected" = "$actual" ] || die "checksum mismatch for $asset"

tar -xzf "$tmp/$asset" -C "$tmp"
mkdir -p "$INSTALL_DIR"
install -m 755 "$tmp/rosup" "$INSTALL_DIR/rosup"

say "Installed $("$INSTALL_DIR/rosup" --version) to $INSTALL_DIR/rosup"
case ":$PATH:" in
    *":$INSTALL_DIR:"*) ;;
    *) say "Add $INSTALL_DIR to PATH, e.g.: echo 'export PATH=\"$INSTALL_DIR:\$PATH\"' >> ~/.bashrc" ;;
esac
# Suggest a distro: nothing when one is installed, else the one this
# Ubuntu release has binaries for.
guide="https://github.com/$REPO/blob/main/docs/guide/installation.md"
installed=""
for d in /opt/ros/*/setup.sh; do
    [ -e "$d" ] && installed="$installed $(basename "$(dirname "$d")")"
done
if [ -n "$installed" ]; then
    say "ROS 2 found in /opt/ros:$installed. Next: rosup new my_pkg   (see $guide)"
else
    codename=""
    [ -r /etc/os-release ] && codename="$(. /etc/os-release && echo "${UBUNTU_CODENAME:-}")"
    case "$codename" in
        jammy) distro=humble ;;
        noble) distro=jazzy ;;
        *) distro="" ;;
    esac
    if [ -n "$distro" ]; then
        say "Next: rosup distro install $distro   (see $guide)"
    else
        say "Next: rosup distro list, then rosup distro install <distro>   (see $guide)"
    fi
fi
