#!/bin/sh
# Builds the single orcha binary for this Mac, with the Linux x86_64 build embedded
# so that `orcha deploy` can install it on your Rex hosts.
set -e
cd "$(dirname "$0")"
rustup target add x86_64-unknown-linux-musl >/dev/null 2>&1 || true
ORCHA_LINUX_BIN= cargo build --release --target x86_64-unknown-linux-musl
LINUX="$PWD/target/x86_64-unknown-linux-musl/release/orcha"
ORCHA_LINUX_BIN="$LINUX" cargo build --release
mkdir -p dist
# Replace the files (new inode) and sign ad hoc: copying over a binary that was
# already run makes macOS kill it (stale code signature) on Apple Silicon.
rm -f dist/orcha dist/orcha-linux-x86_64
cp target/release/orcha dist/orcha
cp "$LINUX" dist/orcha-linux-x86_64
codesign --force --sign - dist/orcha >/dev/null 2>&1 || true
ls -lh dist
