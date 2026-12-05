#!/bin/bash
# 编译 Linux x86_64 版（在 WSL 里跑，和阿里云那台同为 Ubuntu 26.04）
set -e
SRC="/mnt/c/Users/dongy/Documents/Deepseek Project/tmp/nexus-prd/nexus-rs"
rm -rf "$HOME/nexus-rs"
mkdir -p "$HOME/nexus-rs"
tar -C "$SRC" --exclude=target -cf - . | tar -C "$HOME/nexus-rs" -xf -
cd "$HOME/nexus-rs"
export PATH="$HOME/.cargo/bin:/usr/bin:/bin:/usr/local/bin"
cargo build --release -p nexusd 2>&1 | tail -4
file target/release/nexusd
ls -lh target/release/nexusd | awk '{print $5}'
