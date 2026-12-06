# Linux 上的工作台（Crafting Table）

`crafting-table-0.1.2-<架构>.tar.gz` 包含 0.1.2 版工作台中心和执行端。用于安装和运维的稳定标识包括 `antou-center`、`antou-worker`、同名 systemd 服务、`antou` 服务账号，以及健康接口中的 `service: antou`。

运行 `uname -m` 和 `getconf GNU_LIBC_VERSION` 选择 x86_64 或 aarch64 包。两个包均以 glibc 2.28 为构建基线。以下步骤适用于使用 systemd 的 Linux。执行 PDF 任务的机器需安装 `pdfinfo` 与 `pdftoppm`，Debian 和 Ubuntu 可用 `sudo apt install poppler-utils`。运行 `antou-worker --capabilities` 可查看当前进程的执行能力。

## 安装或升级中心

解压发布包，在解压目录运行以下命令。首次在同一云机运行执行端时加 `--with-worker`，安装器会登记回环地址上的 `center` 设备并启动执行端。

```sh
sudo ./install-server.sh
# 新部署需要同机执行端时
sudo ./install-server.sh --with-worker
```

升级在新包的解压目录运行同一命令。安装器沿用 `/var/lib/antou` 中的数据库、原件、`owner.key` 和现有配对文件，保留 `/etc/antou/worker.env` 及 systemd drop-in。已配置同机执行端的部署会一起更新。重复运行同一安装包时，已启用且正在运行的服务继续工作。二进制或基础 unit 有变化时，安装器更新并重启对应服务。

工作台中心的本机地址为 `http://127.0.0.1:8765`。安装器启动并校验健康接口。Windows 或 Android 客户端填写部署前准备的私网 HTTPS 地址。登录凭据见服务器数据目录中的 `owner.key`。

## 转图和备份

需要让本机执行端转换 PDF 时，在 Debian 或 Ubuntu 安装 `poppler-utils`，重启执行端后在设备列表核对 PDF 能力。

使用 Python 3.11 或更新版本运行随包安装的备份工具。备份含中心登录凭据和完整项目数据，应存入当前用户或管理员的私有目录。

```sh
sudo python3 /usr/local/bin/antou-backup.py backup /var/lib/antou /root/antou-backup.zip
sudo python3 /usr/local/bin/antou-backup.py restore /root/antou-backup.zip /var/lib/antou-restored
sudo chown -R antou:antou /var/lib/antou-restored
```

还原工具校验数据库和每份原件的摘要。用还原目录启动独立的测试中心，核对旧项目和登录后再切换服务的数据目录。

## 阿里云 DNS 和私网 HTTPS

安装器调用随包提供的 `aliyun-dns.sh` 检测内置 DNS 与 Tailscale 证书解析。只有检测确认冲突时，交互式安装才会询问是否启用持久修复，默认选否。无人值守安装默认报告冲突。已授权的无人值守安装可用 `--repair-aliyun-dns`，有确切冲突时应用修复。

重装或升级时，安装器会更新已启用的工作台 DNS 修复脚本及服务文件，仅在文件有变化时重载 systemd。该服务沿用 `antou-aliyun-dns.service`。

```sh
# 只读检测，沿用检测工具的退出码
sudo ./install-server.sh --check-network

# 安装并授权在检测确认后启用 DNS 修复
sudo ./install-server.sh --repair-aliyun-dns
```

只读检测返回 `0` 表示无需安装修复，`10` 表示确认存在冲突，其余退出码表示检测未完成。请查看命令输出。安装完成后用 `tailscale serve status` 查看已有私网 HTTPS 入口，用 `curl --noproxy '*' -fsS http://127.0.0.1:8765/api/v1/health` 检查本机 API。Tailscale 管理端的证书权限和 Serve 转发仍由该私网的管理员配置。

## 独立执行端

独立的树莓派或 Windows 执行端在中心机器上生成专属配对文件。将下一行的域名换成实际中心域名。只把这份设备文件交给对应设备。

```sh
sudo -u antou /usr/local/bin/antou-center --data /var/lib/antou pair pi4 --server https://CENTER_FQDN --out /var/lib/antou/pi4.device.json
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
