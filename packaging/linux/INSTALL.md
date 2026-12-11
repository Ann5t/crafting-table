# Linux 上的工作台（Crafting Table）

`crafting-table-<版本>-<目标>.tar.gz` 包含 `crafting-table-center` 和 `crafting-table-worker`、systemd 服务，以及备份和安装工具。服务使用 `crafting-table` 账号和组，数据存放在 `/var/lib/crafting-table`。ChatGPT 套餐由中枢直接连接。 [ChatGPT 套餐授权](../../docs/network-setup.md#云端-codex-授权)

运行 `uname -m` 和 `getconf GNU_LIBC_VERSION` 选择 x86_64 或 aarch64 包。两个包均以 glibc 2.28 为构建基线。安装需要 systemd 和 Python 3.8 或更高版本。在 Debian 和 Ubuntu 上，安装器会通过 apt 补装缺少的 Poppler、中枢扫描识别组件或执行端所需的 Bubblewrap。独立执行端可用 `crafting-table-worker --capabilities` 查看当前能力。

## 首次部署

在云安全组和系统防火墙放行公网 TCP 443。选择域名时，把 DNS 指向这台云机。也可以直接用自己的固定公网 IPv4 或 IPv6。选择独立 HTTPS 安装时，云机的 TCP 443 需要空闲。[阿里云安全组](https://www.alibabacloud.com/help/zh/ecs/user-guide/start-using-security-groups)

在电脑上登录 GitHub，从发布页下载适合云机的服务包。打开终端，进入安装包所在目录。下面以 x64 为例，换成自己的 SSH 用户和公网 IP。ARM64 机器把命令里的 `x86_64` 换成 `aarch64`。 [工作台发布页](https://github.com/Ann5t/crafting-table/releases)

```sh
scp ./crafting-table-0.3.10-x86_64-unknown-linux-gnu.tar.gz ubuntu@203.0.113.10:~/
ssh ubuntu@203.0.113.10
```

以下命令在已登录的云机执行。Ubuntu 或 Debian 可用前两行安装 Python 和证书。

```sh
sudo apt-get update
sudo apt-get install -y ca-certificates python3
tar -xzf ~/crafting-table-0.3.10-x86_64-unknown-linux-gnu.tar.gz
cd ~/crafting-table-0.3.10-x86_64-unknown-linux-gnu
sudo ./install-server.sh --guided
```

输入自己的公网域名或 IP。安装器会登记同机执行端、启动中心与 HTTPS 服务，在证书和健康接口通过检查后给出一行连接码。打开新版工作台，把这行粘贴到「管理凭据或连接码」，点「连接中枢」。连接码包含管理凭据，请私下保管。

如果证书还在签发，确认 DNS 和 TCP 443 后，从解压目录用下面的命令再查看。Linux 云机上的操作可用 `--public-address 你的域名或公网IP` 代替交互输入。只在服务器本机试用时，可以在引导中留下空白。

```sh
sudo ./install-server.sh --connection-code
```

公网引导安装使用独立的 `crafting-table-https` 服务，按需下载并校验 Caddy。云机无法下载时，可在电脑下载该架构的官方 `.tar.gz` 包并上传，安装时加上 `--caddy-archive 文件路径`。已有反向代理或使用 0.2.4 时，沿用下文的[公网 HTTPS 入口](#公网-https-入口)。[Caddy v2.11.9 发行包](https://github.com/caddyserver/caddy/releases/tag/v2.11.9) · [Let's Encrypt TCP 443 证书验证](https://letsencrypt.org/docs/challenge-types/#tls-alpn-01)

## 扫描 PDF 和语音附件

如果安装器提示 PDF 组件尚未就绪，或现有中枢提示缺少 Poppler、OCR，在中枢的 Debian 或 Ubuntu 终端执行以下命令。装好后可在原对话重试，用预览器显示的 PDF 页码指定扫描页。

```sh
sudo apt-get update
sudo apt-get install -y poppler-utils tesseract-ocr tesseract-ocr-eng tesseract-ocr-chi-sim
```

需要语音转写时，再安装音频解码器和约 240 MB 的离线模型。转写在中枢本机完成。

```sh
sudo apt-get install -y ffmpeg
sudo python3 install-media.py
```

已有自定义工具时，可以通过中枢服务环境配置 `CRAFTING_TABLE_TESSERACT_BIN` 或 `CRAFTING_TABLE_FFMPEG_BIN`。中枢默认识别简体中文和英文，可用 `CRAFTING_TABLE_OCR_LANG` 指定已安装的识别语言。语音资产默认保存在 `/usr/local/lib/crafting-table/sensevoice`，也可将 `CRAFTING_TABLE_SENSEVOICE_DIR` 指向另一个已安装目录。云机无法直接下载时，安装脚本可用 `--assets` 读取电脑上预先下载并传到云机的固定版本文件。 [SenseVoice 模型](https://huggingface.co/csukuangfj/sherpa-onnx-sense-voice-zh-en-ja-ko-yue-2024-07-17/tree/2365baeacb507f821a0c8120fcee3d484dba7a07) · [离线运行时](https://github.com/k2-fsa/sherpa-onnx/releases/tag/v2.0.3)

## 升级中心

先让执行端完成正在运行的任务。在新版服务包的解压目录运行安装器。已配置的同机执行端会一起更新。

```sh
sudo ./install-server.sh
```

从 0.2.1 或更早版本升级时，安装器会停止旧服务，将 `/var/lib/antou` 中的数据库、原件、`owner.key`、设备配对和本地回执复制到新目录。已有的 `/etc/antou/worker.env` 会以 root 私有权限复制到 `/etc/crafting-table/worker.env`。如果已设置新版环境文件，会沿用该文件。旧服务的自定义 systemd drop-in 留在旧路径，可按新版 unit 名称和路径逐项核对后迁移。

新服务通过检查后，安装器停用旧开机启动项。失败时安装器还原原有服务。迁移失败后已生成的新状态如存在，会留在安装器输出的 root 私有目录供排查。旧数据目录和原单位文件作为回退依据。已迁移的中心直接用新版包重复安装即可。已配置的同机执行端会一起更新。

工作台中心的本机地址为 `http://127.0.0.1:8765`。安装器启动并校验健康接口。远程连接使用部署者配置的公网 HTTPS 入口。

## 公网 HTTPS 入口

已有反代或使用 0.2.4 时，可运行 `sudo ./install-server.sh --with-worker`，再让自己的 HTTPS 站点转发到 `127.0.0.1:8765`。服务器安全组和防火墙对外放行 HTTPS 端口，中心的 8765 端口只供本机使用。当前引导安装需要使用空闲的 TCP 443，已占用时可继续使用这套自配入口。

反向代理向中心设置 `X-Forwarded-For`，以便中心识别转发请求。同机执行端的 `center` 身份只通过直接回环连接使用。Caddy 默认设置此头部。[Caddy 转发头部](https://caddyserver.com/docs/caddyfile/directives/reverse_proxy#defaults)

以下示例使用 Caddy。按 Debian 或 Ubuntu 的安装方法设置 Caddy，在 `/etc/caddy/Caddyfile` 写入你的站点配置。已有站点配置时，按站点补入新入口。[安装 Caddy](https://caddyserver.com/docs/install#debian-ubuntu-raspbian)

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

写好站点配置后，校验配置并让服务生效。

```sh
sudo caddy validate --config /etc/caddy/Caddyfile
sudo systemctl enable --now caddy
sudo systemctl reload caddy
```

从服务器之外的设备访问健康接口，用自己的地址替换示例。证书校验应通过，响应应包含 `"service":"crafting-table"` 和 `"ok":true`。

```sh
curl -fsS https://worktable.example.com/api/health
```

已有 HTTPS 入口可运行 `sudo ./install-server.sh --connection-code https://你的域名` 生成连接码。旧版客户端可填入完整 HTTPS 地址和 `/var/lib/crafting-table/owner.key` 中的管理凭据。切换现有入口时，先确认公网地址能登录，再从客户端设置更新中心地址。远程执行端按下文迁移。

## 转图和备份

需要让本机执行端转换 PDF 时，在 Debian 或 Ubuntu 安装 `poppler-utils`，重启执行端后在对话内核对 PDF 结果。要验证跨端同步，可在工作台新对话里附上两页 PDF，执行位置选「自动选择」，发送「把附件逐页转成 PNG」，再用另一台客户端打开同一对话查看回执。[两页 PDF 样本](https://github.com/Ann5t/crafting-table/blob/crafting-table-v0.2.4/tests/two-pages.pdf)

使用 Python 3.11 或更新版本运行随包安装的备份工具。备份含中心登录凭据和完整项目数据，应存入当前用户或管理员的私有目录。

```sh
sudo python3 /usr/local/bin/crafting-table-backup.py backup /var/lib/crafting-table /root/crafting-table-backup.zip
sudo python3 /usr/local/bin/crafting-table-backup.py restore /root/crafting-table-backup.zip /var/lib/crafting-table-restored
sudo chown -R crafting-table:crafting-table /var/lib/crafting-table-restored
```

还原工具校验数据库和每份原件的摘要。用还原目录启动独立的测试中心，核对旧项目和登录后再切换服务的数据目录。

## 独立执行端

如需从聊天在执行端的项目目录中读写文件、运行命令，按[工作目录和终端配置](https://github.com/Ann5t/crafting-table/blob/main/docs/workspaces.md)登记目录并启用隔离终端。

1. 在云服务器为树莓派生成配对文件。换成客户端连接时使用的 HTTPS 地址。第二行将文件复制到 SSH 登录用户的主目录，方便通过 SFTP 取走。

   ```sh
   sudo -u crafting-table /usr/local/bin/crafting-table-center --data /var/lib/crafting-table pair pi4 --server https://worktable.example.com --out /var/lib/crafting-table/pi4.device.json
   sudo install -m 600 -o "$(id -un)" -g "$(id -gn)" /var/lib/crafting-table/pi4.device.json "$HOME/pi4.device.json"
   ```

2. 把 `pi4.device.json` 和 Linux ARM64 安装包传到树莓派的主目录。SSH 登录树莓派，运行以下命令。

   ```sh
   tar -xzf ~/crafting-table-0.3.10-aarch64-unknown-linux-gnu.tar.gz
   cd ~/crafting-table-0.3.10-aarch64-unknown-linux-gnu
   sudo ./install-server.sh --worker-only --device-config ~/pi4.device.json
   ```

3. 在工作台的「设置 → 设备」看到 `pi4` 在线后，可在聊天的对话选项里选择它。

升级已使用 systemd 的独立执行端时，只需在新版解压目录运行 `sudo ./install-server.sh --worker-only`。需要同时切换公网入口时加上 `--server`，安装器更新配对地址并保留设备 ID 和凭据。此前通过终端手动启动的旧执行端，先退出旧进程，再以原先使用的配对文件执行首次安装命令。

```sh
sudo ./install-server.sh --worker-only --server https://worktable.example.com
```

通过 `systemctl is-active crafting-table-worker` 查看服务是否启动，再到工作台的设备列表核对原设备已上线。配对文件 `/var/lib/crafting-table/node.device.json` 的权限是 `0600`。编辑仅 root 可读的 `/etc/crafting-table/worker.env`，用 `CRAFTING_TABLE_DEEPSEEK_KEY`、`CRAFTING_TABLE_MINIMAX_KEY` 和 `CRAFTING_TABLE_OUTBOUND_PROXY` 配置模型密钥和显式代理。旧环境文件中的 `ANTOU_` 变量仍可识别。撤销设备时，从中心运行 `crafting-table-center --data /var/lib/crafting-table revoke pi4`。已回存的项目资料保留在中心。
