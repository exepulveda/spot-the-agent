#!/bin/sh
# Builds the release files for Apple silicon Macs and 64-bit Intel Linux into
# target/dist. Run it on a Mac with cargo-zigbuild and zig installed.
set -eu
cd "$(dirname "$0")/.."

# Keep the builder's home folder out of the binaries.
RUSTFLAGS="--remap-path-prefix=${CARGO_HOME:-$HOME/.cargo}=/cargo"
RUSTFLAGS="$RUSTFLAGS --remap-path-prefix=$(rustc --print sysroot)=/rust"
RUSTFLAGS="$RUSTFLAGS --remap-path-prefix=$PWD=/src"
export RUSTFLAGS

mac=aarch64-apple-darwin
linux=x86_64-unknown-linux-musl
rustup target add "$mac" "$linux"
cargo build --release --locked --target "$mac"
cargo zigbuild --release --locked --target "$linux"

mkdir -p target/dist
cp "target/$mac/release/spot-the-agent" target/dist/spot-the-agent-macos-arm64
cp "target/$linux/release/spot-the-agent" target/dist/spot-the-agent-linux-x86_64
cd target/dist
shasum -a 256 spot-the-agent-macos-arm64 spot-the-agent-linux-x86_64 > SHA256SUMS
cat SHA256SUMS
