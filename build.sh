#!/bin/sh
# Builds orcha for this machine, puts it on your PATH (~/.local/bin/orcha) and
# installs the shell completions.
# On macOS the static Linux x86_64 build is embedded too, so `orcha deploy`
# can install orcha on your Rex hosts. Set PREFIX to install elsewhere.
set -e
cd "$(dirname "$0")"

OS=$(uname -s)
BIN_DIR="${PREFIX:-$HOME/.local/bin}"
LINUX_TARGET=x86_64-unknown-linux-musl
LINUX_BIN=""

if [ "$OS" = "Darwin" ]; then
    if rustup target add "$LINUX_TARGET" >/dev/null 2>&1 &&
       ORCHA_LINUX_BIN= cargo build --release --target "$LINUX_TARGET"; then
        LINUX_BIN="$PWD/target/$LINUX_TARGET/release/orcha"
    else
        echo "warning: no Linux build, so 'orcha deploy' will not work from this binary" >&2
    fi
fi

ORCHA_LINUX_BIN="$LINUX_BIN" cargo build --release
mkdir -p dist
# Replace the file (new inode) and sign ad hoc on macOS: copying over a binary
# that was already run makes macOS kill it (stale code signature) on Apple Silicon.
rm -f dist/orcha dist/orcha-linux-x86_64
cp target/release/orcha dist/orcha
[ -n "$LINUX_BIN" ] && cp "$LINUX_BIN" dist/orcha-linux-x86_64
[ "$OS" = "Darwin" ] && codesign --force --sign - dist/orcha >/dev/null 2>&1 || true

# Put it on the PATH and install the shell completions (install.sh does both).
ls -lh dist
ORCHA_LOCAL="$PWD/dist/orcha" PREFIX="$BIN_DIR" sh ./install.sh
