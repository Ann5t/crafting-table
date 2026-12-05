#!/bin/bash
# 在 WSL 里编 Linux 版并打成 .deb（amd64 + arm64）
set -e
SRC="/mnt/c/Users/dongy/Documents/Deepseek Project/tmp/nexus-prd/nexus-rs"
OUT="/mnt/c/Users/dongy/Documents/Deepseek Project/tmp/nexus-prd/dist"
VER="0.4.0"
rm -rf "$HOME/nexus-rs"
mkdir -p "$HOME/nexus-rs"
tar -C "$SRC" --exclude=target -cf - . | tar -C "$HOME/nexus-rs" -xf -
cd "$HOME/nexus-rs"
export PATH="$HOME/.cargo/bin:/usr/bin:/bin:/usr/local/bin"

echo "==> amd64"
cargo build --release -p nexusd -p nexus-agentd 2>&1 | tail -2

echo "==> arm64"
export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER=aarch64-linux-gnu-gcc
cargo build --release --target aarch64-unknown-linux-gnu -p nexusd -p nexus-agentd 2>&1 | tail -2

mk_deb() {
  local name="$1" arch="$2" bin_src="$3" bin_dst="$4"
  local root="/tmp/deb-$name-$arch"
  rm -rf "$root"
  mkdir -p "$root/DEBIAN" "$root/usr/bin" "$root/lib/systemd/system" "$root/opt/nexus/adapters"
  install -m 0755 "$bin_src" "$root/usr/bin/$bin_dst"

  cat >"$root/DEBIAN/control" <<EOF
Package: $name
Version: $VER
Section: utils
Priority: optional
Architecture: $arch
Maintainer: nexus <nexus@example.com>
Description: Nexus distributed agent network
EOF

  if [ "$name" = "nexus-hub" ]; then
    install -m 0644 "$SRC/../app/nexusd.service" "$root/lib/systemd/system/nexusd.service"
    cp "$SRC/../adapters/"*.yaml "$root/opt/nexus/adapters/" 2>/dev/null || true
    printf '#!/bin/sh\nset -e\nsystemctl daemon-reload || true\nsystemctl enable nexusd || true\nsystemctl restart nexusd || true\necho "nexusd 已启动：http://<本机IP>:8080/（token 在 journalctl -u nexusd 里）"\nexit 0\n' >"$root/DEBIAN/postinst"
    printf '#!/bin/sh\nset -e\nsystemctl stop nexusd || true\nsystemctl disable nexusd || true\nexit 0\n' >"$root/DEBIAN/prerm"
  else
    install -m 0644 "$SRC/../app/nexus-agent.service" "$root/lib/systemd/system/nexus-agent.service"
    printf '#!/bin/sh\nset -e\nsystemctl daemon-reload || true\necho "装好了。编辑 /etc/nexus/agent.conf 填 hub 地址，然后 systemctl enable --now nexus-agent"\nexit 0\n' >"$root/DEBIAN/postinst"
    printf '#!/bin/sh\nset -e\nsystemctl stop nexus-agent || true\nsystemctl disable nexus-agent || true\nexit 0\n' >"$root/DEBIAN/prerm"
  fi
  chmod 0755 "$root/DEBIAN/postinst" "$root/DEBIAN/prerm"
  mkdir -p "$OUT"
  dpkg-deb --build --root-owner-group "$root" "$OUT/${name}_${VER}_${arch}.deb" >/dev/null
  echo "   -> ${name}_${VER}_${arch}.deb"
}

mk_deb nexus-hub amd64 target/release/nexusd nexusd
mk_deb nexus-agent amd64 target/release/nexus-agentd nexus-agentd
mk_deb nexus-hub arm64 target/aarch64-unknown-linux-gnu/release/nexusd nexusd
mk_deb nexus-agent arm64 target/aarch64-unknown-linux-gnu/release/nexus-agentd nexus-agentd

ls -lh "$OUT"/*.deb | awk '{print $9, $5}'
