#!/bin/sh
# Install the Cacheteria engine from GitHub Releases on macOS or Linux.
#
#   curl -fsSL https://github.com/jdubois/cacheteria/releases/latest/download/install.sh | sh
#
# Environment overrides:
#   CACHETERIA_VERSION      X.Y.Z, vX.Y.Z or edge (default: the release this script came from)
#   CACHETERIA_INSTALL_DIR  target directory (default: $HOME/.local/bin)
#
# The release workflow replaces the placeholders below when it publishes this
# script, so each release's installer installs that release's binaries.
set -eu

release_tag='@CACHETERIA_RELEASE_TAG@'
repository='@CACHETERIA_REPOSITORY@'
case "$repository" in @*) repository=jdubois/cacheteria ;; esac

say() { printf 'cacheteria-install: %s\n' "$*" >&2; }
fail() {
  say "error: $*"
  exit 1
}

download() {
  if command -v curl > /dev/null 2>&1; then
    curl -fsSL --proto '=https' --tlsv1.2 --retry 3 -o "$2" "$1"
  elif command -v wget > /dev/null 2>&1; then
    wget -q --https-only --tries=3 -O "$2" "$1"
  else
    fail "curl or wget is required"
  fi
}

latest_tag() {
  url="https://github.com/$repository/releases/latest"
  if command -v curl > /dev/null 2>&1; then
    location=$(curl -fsSLI --proto '=https' --tlsv1.2 -o /dev/null -w '%{url_effective}' "$url")
  else
    location=$(wget -q --https-only --max-redirect=0 -S -O /dev/null "$url" 2>&1 |
      awk 'tolower($1) == "location:" { print $2 }' | tr -d '\r' | tail -n 1) || true
  fi
  tag=${location##*/tag/}
  [ -n "$tag" ] && [ "$tag" != "$location" ] || fail "could not find the latest release of $repository"
  printf '%s\n' "$tag"
}

os=$(uname -s)
arch=$(uname -m)
case "$arch" in
  x86_64 | amd64) arch=x64 ;;
  arm64 | aarch64) arch=arm64 ;;
  *) fail "no prebuilt engine for CPU $arch; see https://github.com/$repository/blob/main/docs/build-from-source.md" ;;
esac
case "$os" in
  Darwin)
    os=macos
    # A shell running under Rosetta reports x86_64 on Apple silicon.
    if [ "$arch" = x64 ] && [ "$(sysctl -n sysctl.proc_translated 2> /dev/null || echo 0)" = 1 ]; then
      arch=arm64
    fi
    ;;
  Linux)
    os=linux
    glibc=$(getconf GNU_LIBC_VERSION 2> /dev/null | awk '{ print $2 }') || true
    if [ -z "$glibc" ]; then
      fail "the Linux engine needs glibc 2.39+ (musl is not supported); see https://github.com/$repository/blob/main/docs/build-from-source.md"
    fi
    major=${glibc%%.*}
    minor=${glibc#*.}
    minor=${minor%%.*}
    if [ "$major" -lt 2 ] || { [ "$major" -eq 2 ] && [ "$minor" -lt 39 ]; }; then
      fail "the Linux engine needs glibc 2.39+, found $glibc; see https://github.com/$repository/blob/main/docs/build-from-source.md"
    fi
    ;;
  *) fail "unsupported OS $os; on Windows use install.ps1" ;;
esac
asset="cacheteria-$os-$arch"

if [ -n "${CACHETERIA_VERSION:-}" ]; then
  case "$CACHETERIA_VERSION" in
    edge | v*) tag=$CACHETERIA_VERSION ;;
    *) tag="v$CACHETERIA_VERSION" ;;
  esac
else
  case "$release_tag" in
    @*) tag=$(latest_tag) ;;
    *) tag=$release_tag ;;
  esac
fi

install_dir=${CACHETERIA_INSTALL_DIR:-${HOME:?HOME is not set}/.local/bin}
base="https://github.com/$repository/releases/download/$tag"

work=$(mktemp -d 2> /dev/null || mktemp -d -t cacheteria)
trap 'rm -rf "$work"' EXIT
trap 'exit 1' HUP INT TERM

say "downloading $asset from $repository $tag"
download "$base/SHA256SUMS" "$work/SHA256SUMS" || fail "could not download SHA256SUMS for $tag"
download "$base/$asset" "$work/$asset" || fail "could not download $asset for $tag"

expected=$(awk -v f="$asset" '$2 == f || $2 == "*" f { print $1 }' "$work/SHA256SUMS")
if command -v sha256sum > /dev/null 2>&1; then
  actual=$(sha256sum < "$work/$asset" | cut -d' ' -f1)
elif command -v shasum > /dev/null 2>&1; then
  actual=$(shasum -a 256 < "$work/$asset" | cut -d' ' -f1)
else
  fail "sha256sum or shasum is required to verify the download"
fi
[ -n "$expected" ] || fail "$asset is not listed in SHA256SUMS for $tag"
[ "$expected" = "$actual" ] || fail "checksum mismatch for $asset ($tag): expected $expected, got $actual"

mkdir -p "$install_dir"
# Rename into place so a running engine keeps its original file.
staged="$install_dir/.cacheteria.$$"
cp "$work/$asset" "$staged"
chmod 755 "$staged"
mv -f "$staged" "$install_dir/cacheteria" || {
  rm -f "$staged"
  fail "could not write $install_dir/cacheteria"
}

version=$("$install_dir/cacheteria" --version) || fail "$install_dir/cacheteria does not run on this machine"
say "installed $version to $install_dir/cacheteria (checksum verified)"
case ":${PATH:-}:" in
  *":$install_dir:"*) ;;
  *)
    say "$install_dir is not on your PATH. Add this line to your shell profile:"
    say "  export PATH=\"$install_dir:\$PATH\""
    ;;
esac
