#!/bin/sh
set -eu

bundle=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd -P)
state=/var/lib/antou
bin=/usr/local/bin
units=/etc/systemd/system
session=/run/antou-install
device=$state/node.device.json
endpoint=http://127.0.0.1:8765
center_unit=antou-center.service
worker_unit=antou-worker.service
center_pending=$session/center.pending
worker_pending=$session/worker.pending
with_worker=no

usage() {
    cat <<'EOF'
安装工作台（Crafting Table）Linux 服务端

  sudo ./install-server.sh [--with-worker]

  --with-worker        同时安装或更新云机上的执行端
EOF
}

die() {
    printf '%s\n' "$*" >&2
    exit 1
}

while [ "$#" -gt 0 ]; do
    case $1 in
        --with-worker) with_worker=yes ;;
        --help|-h) usage; exit 0 ;;
        *) printf '未知安装选项 %s\n' "$1" >&2; usage >&2; exit 2 ;;
    esac
    shift
done

[ "$(id -u)" = 0 ] || die '请用 sudo 运行服务端安装。'
for tool in curl cmp flock getent groupadd install mktemp runuser stat systemctl useradd; do
    command -v "$tool" >/dev/null 2>&1 || die "安装需要 $tool。"
done

[ ! -L "$session" ] || die "安装锁目录不应为符号链接。请检查 $session。"
if [ ! -d "$session" ]; then
    install -d -m 700 -o root -g root -- "$session"
fi
umask 077
exec 9>"$session/lock"
flock -n 9 || die '另一个工作台安装正在执行。'

if [ -f "$units/$center_unit" ] && [ -f "$units/$worker_unit" ] && [ -f "$device" ]; then
    with_worker=yes
fi
for package_file in antou-center "$center_unit" backup_center.py; do
    [ -f "$bundle/$package_file" ] || die "安装包缺少 $package_file。"
done
if [ "$with_worker" = yes ]; then
    for package_file in antou-worker "$worker_unit"; do
        [ -f "$bundle/$package_file" ] || die "安装包缺少 $package_file。"
    done
fi

getent group antou >/dev/null || groupadd --system antou
getent passwd antou >/dev/null || useradd --system --gid antou --home-dir "$state" --shell /usr/sbin/nologin --no-create-home antou
service_uid=$(id -u antou)
service_gid=$(getent group antou | cut -d: -f3)
[ "$service_uid" != 0 ] && [ "$service_gid" != 0 ] || die '工作台需要独立的 antou 服务账号和用户组。'

[ ! -L "$state" ] || die "数据目录不应为符号链接。请检查 $state。"
if [ ! -d "$state" ]; then
    install -d -m 700 -o antou -g antou -- "$state"
fi
[ "$(stat -c '%u:%g' -- "$state")" = "$service_uid:$service_gid" ] || die "请核对 $state 的所有者，服务账号为 antou:antou。"
for folder in "$bin" "$units"; do
    [ -d "$folder" ] || install -d -m 755 -o root -g root -- "$folder"
done

staged=
trap 'if [ -n "$staged" ]; then rm -f -- "$staged"; fi' 0
trap 'exit 129' HUP
trap 'exit 130' INT
trap 'exit 143' TERM

publish() {
    if [ -f "$2" ] && cmp -s -- "$1" "$2"; then
        return 0
    fi
    staged=$(mktemp "$2.antou.XXXXXX")
    install -m "$3" -o root -g root -- "$1" "$staged"
    case $2 in
        "$bin/antou-center") runuser -u antou -g antou -- "$staged" --version >/dev/null || die '无法运行安装包中的中心程序，请核对 Linux 架构及 glibc。' ;;
        "$bin/antou-worker") runuser -u antou -g antou -- "$staged" --capabilities >/dev/null || die '无法运行安装包中的执行端，请核对 Linux 架构及 glibc。' ;;
    esac
    # Mark before replacing an installed file, so a retry still applies the new build.
    if [ -n "$4" ]; then : > "$4"; fi
    mv -fT -- "$staged" "$2"
    staged=
}

activate() {
    if [ "$(systemctl is-enabled "$1" 2>/dev/null || :)" != enabled ]; then
        systemctl enable "$1"
    fi
    if systemctl is-active --quiet "$1"; then
        if [ -f "$2" ]; then
            systemctl restart "$1"
        fi
    else
        systemctl start "$1"
    fi
}

publish "$bundle/backup_center.py" "$bin/antou-backup.py" 644 ""
publish "$bundle/antou-center" "$bin/antou-center" 755 "$center_pending"
publish "$bundle/$center_unit" "$units/$center_unit" 644 "$center_pending"
if [ "$with_worker" = yes ]; then
    publish "$bundle/antou-worker" "$bin/antou-worker" 755 "$worker_pending"
    if [ ! -e "$device" ] && [ ! -L "$device" ]; then
        runuser -u antou -g antou -- "$bin/antou-center" --data "$state" pair center --server "$endpoint" --out "$device" ||
            die "本机执行端配对未完成。若已有 center 登记，请从备份恢复 $device 后重试。"
    fi
    runuser -u antou -g antou -- test -f "$device" && runuser -u antou -g antou -- test -r "$device" ||
        die "请核对现有执行端配对文件 $device 的路径和读取权限。"
    publish "$bundle/$worker_unit" "$units/$worker_unit" 644 "$worker_pending"
fi

if [ -f "$center_pending" ] || { [ "$with_worker" = yes ] && [ -f "$worker_pending" ]; }; then
    systemctl daemon-reload
fi
activate "$center_unit" "$center_pending"
attempts=0
while :; do
    response=$(curl --noproxy '*' -fsS --max-time 2 "$endpoint/api/v1/health" 2>/dev/null) || response=
    if systemctl is-active --quiet "$center_unit" &&
        printf '%s' "$response" | grep -Eq '"service"[[:space:]]*:[[:space:]]*"antou"'; then
        break
    fi
    attempts=$((attempts + 1))
    [ "$attempts" -lt 15 ] || die "工作台中心健康检查未通过。请查看 journalctl -u $center_unit。"
    sleep 1
done
[ ! -f "$center_pending" ] || rm -f -- "$center_pending"

if [ "$with_worker" = yes ]; then
    activate "$worker_unit" "$worker_pending"
    systemctl is-active --quiet "$worker_unit" || die "本机执行端未运行。请查看 journalctl -u $worker_unit。"
    [ ! -f "$worker_pending" ] || rm -f -- "$worker_pending"
fi
printf '工作台中心已通过本机检查 %s/api/v1/health\n' "$endpoint"
printf '%s\n' '远程设备连接前，请按 INSTALL.md 配置公网 HTTPS 入口。'
