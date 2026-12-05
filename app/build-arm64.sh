#!/bin/bash
# 交叉编译 Linux/aarch64 版本（在 WSL 里跑）。
# 需要：rustup target add aarch64-unknown-linux-gnu、gcc-aarch64-linux-gnu
set -e
SRC="/mnt/c/Users/dongy/Documents/Deepseek Project/tmp/nexus-prd/nexus-rs"
rm -rf "$HOME/nexus-rs"
mkdir -p "$HOME/nexus-rs"
tar -C "$SRC" --exclude=target -cf - . | tar -C "$HOME/nexus-rs" -xf -
cd "$HOME/nexus-rs"
export PATH="$HOME/.cargo/bin:/usr/bin:/bin:/usr/local/bin"
export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER=aarch64-linux-gnu-gcc
cargo build --release --target aarch64-unknown-linux-gnu -p nexus-agentd 2>&1 | tail -4
file target/aarch64-unknown-linux-gnu/release/nexus-agentd
