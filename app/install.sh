#!/usr/bin/env bash
# Nexus 节点安装脚本（Linux / 树莓派）
#
#   sudo ./install.sh <hub地址> [配对码]
#   sudo ./install.sh 100.64.0.1:9000 QHFT9YCV
#
# 做的事：装二进制 → 写 systemd 服务 → 开机自启 → 崩溃自动重启。
set -euo pipefail

HUB="${1:-}"
CODE="${2:-}"
if [ -z "$HUB" ]; then
  echo "用法：sudo $0 <hub地址> [配对码]" >&2
  exit 2
fi

SRC="$(cd "$(dirname "$0")" && pwd)/nexus-agentd"
if [ ! -x "$SRC" ]; then
  echo "找不到可执行的 nexus-agentd（应在脚本同目录）" >&2
  exit 3
fi

install -m 0755 "$SRC" /usr/local/bin/nexus-agentd

ARGS="--hub $HUB --id $(hostname) --os linux"
if [ -n "$CODE" ]; then ARGS="$ARGS --code $CODE"; fi

cat >/etc/systemd/system/nexus-agent.service <<EOF
[Unit]
Description=Nexus agent
After=network-online.target
Wants=network-online.target

[Service]
ExecStart=/usr/local/bin/nexus-agentd $ARGS
Restart=always
RestartSec=3
StandardOutput=journal
StandardError=journal

[Install]
WantedBy=multi-user.target
EOF

systemctl daemon-reload
systemctl enable --now nexus-agent
sleep 2
systemctl --no-pager --lines=5 status nexus-agent || true
echo
echo "已安装。查看日志： journalctl -u nexus-agent -f"
