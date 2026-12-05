#!/bin/bash
# 把新编好的 agent 部署到树莓派：停 → 拷 → 启 → 自检。
#
# 为什么要有这个脚本：之前手敲时把 scp 放在 pkill 之前，
# 拷贝因为 Text file busy 失败、输出又被丢掉，于是"改了没生效"查了一整轮。
# 这里每一步都 set -e，失败立刻停。
set -euo pipefail

PI="${PI:-pi@100.123.6.102}"
KEY="${KEY:-app/.ssh/id_ed25519}"
BIN="${BIN:-app/agent-fix}"
REMOTE_BIN="nexus-agentd.new"
HUB="${HUB:-100.110.180.57:9500}"

# 从 Windows 挂载点读 key 时权限是 0777，ssh 会拒绝；拷到 /tmp 收成 600
USE_KEY="$KEY"
if ! ssh-keygen -y -f "$KEY" >/dev/null 2>&1; then
  USE_KEY="/tmp/nexus-deploy-key"
  cp "$KEY" "$USE_KEY"
  chmod 600 "$USE_KEY"
fi

SSH_OPTS=(-i "$USE_KEY" -o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null -o BatchMode=yes -o ConnectTimeout=8)
SCP_OPTS=(-i "$USE_KEY" -o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null)

echo "== 1/5 停掉旧 agent =="
ssh "${SSH_OPTS[@]}" "$PI" 'pkill -x nexus-agentd.ne || true; sleep 2; if pgrep -x nexus-agentd.ne >/dev/null; then echo "还活着，停不掉"; exit 1; fi'

echo "== 2/5 拷贝二进制（失败立刻报错）=="
scp "${SCP_OPTS[@]}" "$BIN" "$PI:/home/pi/$REMOTE_BIN"
ssh "${SSH_OPTS[@]}" "$PI" "chmod +x ~/$REMOTE_BIN"

echo "== 3/5 确认拷过去的是新二进制 =="
LOCAL_SIZE=$(wc -c < "$BIN" | tr -d ' ')
REMOTE_SIZE=$(ssh "${SSH_OPTS[@]}" "$PI" "stat -c %s ~/$REMOTE_BIN")
if [ "$LOCAL_SIZE" != "$REMOTE_SIZE" ]; then
  echo "大小不一致：本地 $LOCAL_SIZE / 远端 $REMOTE_SIZE"
  exit 1
fi
echo "   大小 $REMOTE_SIZE ✓"

echo "== 4/5 启动 =="
# 后台进程会占住 ssh 的输出通道，这里给个超时：超时即视为已启动，下一步再确认
timeout 12 ssh "${SSH_OPTS[@]}" "$PI" "cd ~ && setsid nohup ./$REMOTE_BIN --hub $HUB --id annst-pi --os linux --tags rpi,arm >~/agent.log 2>&1 </dev/null & sleep 3; pgrep -x nexus-agentd.ne >/dev/null" || true

echo "== 5/5 自检 =="
ssh "${SSH_OPTS[@]}" "$PI" "grep -a -E 'connecting|reattach' ~/agent.log | head -3"
echo "完成。"
