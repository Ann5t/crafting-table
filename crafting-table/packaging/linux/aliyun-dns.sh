#!/bin/sh
# Fix only the overlap between ECS DNS replies on its uplink and ts-input's CGNAT filter.
set -eu
umask 077
PATH=/usr/sbin:/usr/bin:/sbin:/bin
export PATH
servers='100.100.2.136 100.100.2.138'
unit=antou-aliyun-dns.service
helper=/usr/local/libexec/antou-aliyun-dns
unit_file=/etc/systemd/system/$unit
rule_tag=antou-aliyun-dns-replies
action=${1:-check}

ecs() {
    grep -Eiq 'Alibaba Cloud|Alibaba\.com' /sys/class/dmi/id/sys_vendor /sys/class/dmi/id/product_name 2>/dev/null
}

uplink() {
    ip -4 route get "$1" 2>/dev/null | awk 'NR==1 {for (i=1;i<NF;i++) if ($i=="dev") {print $(i+1); exit}}'
}

dns_works() {
    if command -v dig >/dev/null; then
        for server in $servers; do
            if answer=$(dig +time=2 +tries=1 +short @"$server" acme-v02.api.letsencrypt.org. A 2>/dev/null) &&
                printf '%s\n' "$answer" | grep -Eq '^[0-9]+\.[0-9]+\.[0-9]+\.[0-9]+$'; then
                return 0
            fi
        done
        return 1
    fi
    timeout 8 getent ahostsv4 acme-v02.api.letsencrypt.org >/dev/null
}

matching_network() {
    nic=$(uplink 100.100.2.136)
    case "$nic" in ''|lo|tailscale*|*[!a-zA-Z0-9_.-]*) return 1;; esac
    [ "$nic" = "$(uplink 100.100.2.138)" ] || return 1
    if command -v resolvectl >/dev/null && dns=$(resolvectl dns "$nic" 2>/dev/null); then
        :
    else
        dns=$(awk '$1=="nameserver" {print $2}' /etc/resolv.conf)
    fi
    for server in $servers; do
        printf '%s\n' "$dns" | tr '[:space:]' '\n' | grep -Fxq "$server" || return 1
    done
    iptables -w 4 -C INPUT -j ts-input 2>/dev/null || return 1
    iptables -w 4 -C ts-input '!' -i tailscale0 -s 100.64.0.0/10 -j DROP 2>/dev/null
}

root_only() {
    [ "$(id -u)" = 0 ] || { echo '请以 sudo 运行云机网络检查。' >&2; exit 2; }
}

rule() {
    operation=$1 server=$2 protocol=$3
    shift 3
    iptables -w 5 "$operation" ts-input "$@" -i "$nic" -s "$server/32" -p "$protocol" --sport 53 \
        -m conntrack --ctstate ESTABLISHED --ctdir REPLY --ctorigdst "$server" --ctorigdstport 53 \
        -m comment --comment "$rule_tag" -j RETURN
}

add_rules() {
    created=''
    for resolver in $servers; do
        for transport in udp tcp; do
            if rule -C "$resolver" "$transport" 2>/dev/null; then continue; fi
            if ! rule -I "$resolver" "$transport" 1; then
                for pair in $created; do rule -D "${pair%:*}" "${pair#*:}" || return 1; done
                return 1
            fi
            created="$resolver:$transport $created"
        done
    done
}

list_owned_rules() {
    listed=$(iptables -w 5 -S) || { echo '无法读取完整防火墙规则以确认清理结果。' >&2; return 1; }
    printf '%s\n' "$listed" | awk -v tag="$rule_tag" '
        $1 == "-A" && $2 == "ts-input" {
            for (i = 3; i < NF; i++) {
                if ($i == "--comment" && ($(i+1) == tag || $(i+1) == "\"" tag "\"")) { print; break }
            }
        }'
}

remove_rules() {
    owned=$(list_owned_rules) || return 1
    devices=$(printf '%s\n' "$owned" | awk '{for(i=1;i<NF;i++) if($i=="-i") print $(i+1)}' | sort -u)
    for nic in $devices; do
        for resolver in $servers; do
            for transport in udp tcp; do
                while rule -C "$resolver" "$transport" 2>/dev/null; do rule -D "$resolver" "$transport" || break; done
            done
        done
    done
    remaining=$(list_owned_rules) || return 1
    [ -z "$remaining" ] || { echo 'Tailscale 入站链仍有工作台 DNS 应答规则，清理未完成。' >&2; return 1; }
}

check() {
    if ! ecs || ! command -v tailscale >/dev/null; then
        echo '当前环境无需阿里云与 Tailscale 的 DNS 适配。'; return 0
    fi
    root_only
    for tool in ip iptables systemctl flock; do
        command -v "$tool" >/dev/null || { echo "缺少 $tool，无法检查这台云机。" >&2; return 2; }
    done
    if ! matching_network; then
        echo '本机未匹配受支持的阿里云 DNS 冲突条件。'; return 0
    fi
    if dns_works; then
        echo '云机可以解析证书服务，无需调整。'; return 0
    fi
    echo '云机到阿里云的 DNS 查询超时。Tailscale 的过滤规则覆盖了这两台 DNS 的回复地址。'
    return 10
}

bundle_dir() {
    CDPATH='' cd -P -- "$(dirname -- "$0")" && pwd
}

managed_dns_unit() {
    [ -f "$helper" ] && [ ! -L "$helper" ] && [ -f "$unit_file" ] && [ ! -L "$unit_file" ] &&
        grep -Fxq "# Fix only the overlap between ECS DNS replies on its uplink and ts-input's CGNAT filter." "$helper" &&
        grep -Fq "$rule_tag" "$helper" &&
        grep -Fxq "ExecStart=$helper apply" "$unit_file" &&
        grep -Fxq 'WantedBy=tailscaled.service' "$unit_file" &&
        [ "$(systemctl is-enabled "$unit" 2>/dev/null)" = enabled ] &&
        [ "$(systemctl show --property=FragmentPath --value "$unit" 2>/dev/null)" = "$unit_file" ]
}

finish_refresh_file() {
    [ -n "$1" ] || return 0
    if [ "$refresh_status" -ne 0 ] && [ "$3" = yes ]; then
        mv -fT -- "$1/previous" "$2" || { echo "无法恢复旧文件，备份位于 $1/previous。" >&2; return 1; }
    fi
    rm -f -- "$1/previous" "$1/replacement" && rmdir -- "$1"
}

finish_refresh() {
    refresh_status=$?
    trap - EXIT HUP INT TERM
    finish_refresh_file "$unit_stage" "$unit_file" "$unit_updated" || true
    finish_refresh_file "$helper_stage" "$helper" "$helper_updated" || true
    if [ "$refresh_status" -ne 0 ] && [ "$reload_attempted" = yes ]; then
        systemctl daemon-reload || echo '恢复旧文件后，systemd 重载仍失败。' >&2
    fi
    exit "$refresh_status"
}

stage_refresh_file() {
    cp -p -- "$2" "$4/previous" && install -m "$3" -- "$1" "$4/replacement"
}

refresh() (
    managed_dns_unit || exit 0
    root_only
    dir=$(bundle_dir)
    source_helper=$dir/aliyun-dns.sh
    source_unit=$dir/$unit
    test -r "$source_helper" && test -r "$source_unit" || { echo '刷新需要随包提供的 DNS 脚本和服务文件。' >&2; exit 1; }
    if cmp -s "$source_helper" "$helper" && cmp -s "$source_unit" "$unit_file"; then exit 0; fi

    exec 8>>/run/antou-aliyun-dns-install.lock
    flock -w 35 8
    managed_dns_unit || exit 0
    helper_stage='' unit_stage='' helper_updated=no unit_updated=no reload_attempted=no
    trap finish_refresh EXIT
    trap 'exit 1' HUP INT TERM
    if ! cmp -s "$source_helper" "$helper"; then
        helper_stage=$(mktemp -d "${helper%/*}/.antou-dns-refresh.XXXXXX")
        stage_refresh_file "$source_helper" "$helper" 755 "$helper_stage"
    fi
    if ! cmp -s "$source_unit" "$unit_file"; then
        unit_stage=$(mktemp -d "${unit_file%/*}/.antou-dns-refresh.XXXXXX")
        stage_refresh_file "$source_unit" "$unit_file" 644 "$unit_stage"
    fi
    if [ -z "$helper_stage" ] && [ -z "$unit_stage" ]; then exit 0; fi
    if [ -n "$helper_stage" ]; then
        helper_updated=yes
        mv -fT -- "$helper_stage/replacement" "$helper"
    fi
    if [ -n "$unit_stage" ]; then
        unit_updated=yes
        mv -fT -- "$unit_stage/replacement" "$unit_file"
    fi
    reload_attempted=yes
    systemctl daemon-reload
)

case "$action" in
    check) check;;
    refresh) refresh;;
    install)
        root_only
        exec 8>>/run/antou-aliyun-dns-install.lock
        flock -w 35 8
        outcome=0; check || outcome=$?
        case "$outcome" in 0) exit 0;; 10) :;; *) exit "$outcome";; esac
        dir=$(bundle_dir)
        test -r "$dir/antou-aliyun-dns.service"
        install -d -m 755 /usr/local/libexec
        install -C -m 755 "$dir/aliyun-dns.sh" "$helper"
        install -C -m 644 "$dir/antou-aliyun-dns.service" "$unit_file"
        systemctl daemon-reload
        previous=disabled
        if systemctl is-enabled --quiet "$unit"; then previous=enabled; fi
        systemctl enable "$unit"
        if systemctl is-active --quiet "$unit"; then set -- "$helper" apply; else set -- systemctl start "$unit"; fi
        if ! "$@" || ! dns_works; then
            if [ "$previous" = disabled ]; then systemctl disable "$unit" || echo '请复核 DNS 修复服务的自启动状态。' >&2; fi
            systemctl stop "$unit" || echo '请复核 DNS 修复服务的运行状态。' >&2
            if "$helper" remove; then echo 'DNS 修复未通过复测，已清理工作台的应答规则。' >&2
            else echo 'DNS 修复未通过复测，清理应答规则失败，请检查服务日志。' >&2; fi
            exit 1
        fi
        echo '阿里云 DNS 已恢复。该设置会随 Tailscale 启动。';;
    apply|remove)
        root_only
        exec 9>>/run/antou-aliyun-dns-rules.lock
        flock -w 25 9
        if [ "$action" = remove ]; then remove_rules; exit 0; fi
        ecs || exit 0
        if ! matching_network; then
            # At boot tailscaled can report ready before its filter chain exists.
            echo '等待 ECS 上行网卡与 Tailscale 过滤规则。' >&2; exit 1
        fi
        add_rules;;
    *) echo 'Usage: aliyun-dns.sh check|install|apply|remove|refresh' >&2; exit 2;;
esac
