# Linux 上的工作台（Crafting Table）

`crafting-table-<版本>-<目标>.tar.gz` 包含工作台中心和执行端。用于安装和运维的稳定标识包括 `antou-center`、`antou-worker`、同名 systemd 服务、`antou` 服务账号，以及健康接口中的 `service: antou`。

运行 `uname -m` 和 `getconf GNU_LIBC_VERSION` 选择 x86_64 或 aarch64 包。两个包均以 glibc 2.28 为构建基线。以下步骤适用于使用 systemd 的 Linux。执行 PDF 任务的机器需安装 `pdfinfo` 与 `pdftoppm`，Debian 和 Ubuntu 可用 `sudo apt install poppler-utils`。运行 `antou-worker --capabilities` 可查看当前进程的执行能力。

## 安装或升级中心

解压发布包，在解压目录运行以下命令。首次在同一云机运行执行端时加 `--with-worker`，安装器会登记回环地址上的 `center` 设备并启动执行端。

```sh
sudo ./install-server.sh
# 新部署需要同机执行端时
sudo ./install-server.sh --with-worker
```

升级在新包的解压目录运行同一命令。安装器沿用 `/var/lib/antou` 中的数据库、原件、`owner.key` 和现有配对文件，保留 `/etc/antou/worker.env` 及 systemd drop-in。已配置同机执行端的部署会一起更新。重复运行同一安装包时，已启用且正在运行的服务继续工作。二进制或基础 unit 有变化时，安装器更新并重启对应服务。

工作台中心的本机地址为 `http://127.0.0.1:8765`。安装器启动并校验健康接口。远程连接使用部署者配置的公网 HTTPS 入口。

## 公网 HTTPS 入口

在同一台服务器上用 HTTPS 反向代理接收远程访问，并将请求转发到 `127.0.0.1:8765`。服务器安全组和防火墙对外放行 HTTPS 端口，中心的 8765 端口只供本机使用。

反向代理向中心设置 `X-Forwarded-For`，以便中心识别转发请求。同机执行端的 `center` 身份只通过直接回环连接使用。Caddy 默认设置此头部。[Caddy 转发头部](https://caddyserver.com/docs/caddyfile/directives/reverse_proxy#defaults)

使用域名时，先把 DNS 记录解析到服务器公网地址。下面以 Caddy 为例，把 `worktable.example.com` 换成自己的域名。使用此示例自动申请证书时，将公网 TCP 80 和 443 转到 Caddy。[Caddy 反向代理说明](https://caddyserver.com/docs/quick-starts/reverse-proxy)

```caddyfile
worktable.example.com {
    reverse_proxy 127.0.0.1:8765
}
```

使用公网 IP 时，可以由 Caddy 2.11 自动申请和续期 Let's Encrypt 的短效 IP 证书。配置示例中的两处 IP 均换成自己的公网 IP。此配置通过公网 TCP 443 验证证书，部署后保持该端口可达，并持久保存 Caddy 的数据目录。[Let's Encrypt IP 证书说明](https://letsencrypt.org/2026/01/15/6day-and-ip-general-availability) · [Caddy ACME 配置](https://caddyserver.com/docs/caddyfile/directives/tls#acme)

```caddyfile
{
    default_sni 203.0.113.10
    auto_https disable_redirects
}

https://203.0.113.10 {
    tls {
        issuer acme {
            dir https://acme-v02.api.letsencrypt.org/directory
            profile shortlived
            disable_http_challenge
        }
    }
    reverse_proxy 127.0.0.1:8765
}
```

已有受客户端信任且覆盖该地址的证书链和私钥时，可以在站点内用 `tls <证书链路径> <私钥路径>` 加载，并安排续期后重新加载 Caddy。迁移期间如已有其他入口占用 443，先确认监听地址，再用 `bind` 将新入口限定在接收公网流量的本机地址。[Caddy 证书配置](https://caddyserver.com/docs/caddyfile/directives/tls) · [Caddy 监听地址](https://caddyserver.com/docs/caddyfile/directives/bind)

从服务器之外的设备访问健康接口，用自己的地址替换示例。证书校验应通过，响应应包含 `"service":"antou"` 和 `"ok":true`。

```sh
curl -fsS https://worktable.example.com/api/v1/health
```

Windows 和 Android 客户端首次打开时填入完整 HTTPS 地址，再用服务器 `/var/lib/antou/owner.key` 中的管理凭据登录。切换现有入口时，先确认公网地址能登录，再从客户端设置更新中心地址。远程执行端只需更新现有配对文件中的 `server` 字段并重启执行端。

## 转图和备份

需要让本机执行端转换 PDF 时，在 Debian 或 Ubuntu 安装 `poppler-utils`，重启执行端后在设备列表核对 PDF 能力。

使用 Python 3.11 或更新版本运行随包安装的备份工具。备份含中心登录凭据和完整项目数据，应存入当前用户或管理员的私有目录。

```sh
sudo python3 /usr/local/bin/antou-backup.py backup /var/lib/antou /root/antou-backup.zip
sudo python3 /usr/local/bin/antou-backup.py restore /root/antou-backup.zip /var/lib/antou-restored
sudo chown -R antou:antou /var/lib/antou-restored
```

还原工具校验数据库和每份原件的摘要。用还原目录启动独立的测试中心，核对旧项目和登录后再切换服务的数据目录。

## 独立执行端

为独立的树莓派或 Windows 执行端在中心机器上生成专属配对文件。将示例中的 HTTPS 地址换成实际的公网中心地址。只把这份设备文件交给对应设备。

```sh
sudo -u antou /usr/local/bin/antou-center --data /var/lib/antou pair pi4 --server https://worktable.example.com --out /var/lib/antou/pi4.device.json
```

在板上，把收到的配对文件存为 `/var/lib/antou/node.device.json`，所有者为 `antou` 且权限为 `0600`。只安装并启动 `antou-worker.service`。如需启用 AI 连接，在执行节点的 `/etc/antou/worker.env` 中设置 `ANTOU_DEEPSEEK_KEY` 或 `ANTOU_MINIMAX_KEY`，并限制该文件的访问权限。显式应用代理可配置 `ANTOU_OUTBOUND_PROXY`。这些配置在执行节点生效。

```sh
getent group antou >/dev/null || sudo groupadd --system antou
getent passwd antou >/dev/null || sudo useradd --system --gid antou --home-dir /var/lib/antou --shell /usr/sbin/nologin antou
sudo install -d -m 700 -o antou -g antou /var/lib/antou
sudo install -m 755 antou-worker /usr/local/bin/
sudo install -m 600 -o antou -g antou pi4.device.json /var/lib/antou/node.device.json
sudo install -m 644 antou-worker.service /etc/systemd/system/
sudo systemctl daemon-reload
sudo systemctl enable --now antou-worker
```

升级已安装的执行端时，从新包复制 `antou-worker`，然后运行 `sudo systemctl restart antou-worker`。继续使用设备原有的 `node.device.json` 和执行端环境文件。撤销一台设备时，从中心所在机器运行 `antou-center --data /var/lib/antou revoke pi4`。任务和已回存的项目资料保留在中心。
