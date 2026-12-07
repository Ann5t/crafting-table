# 工作台公网连接

一台自部署的中心供 Windows、Android 和执行设备使用。部署者提供自己的公网 HTTPS 地址。客户端首次启动时中心地址为空。[从零部署中心及客户端](https://github.com/Ann5t/crafting-table/blob/crafting-table-v0.2.3/README.md#从零部署)

## 部署中心

1. 在有公网 IP 的 Linux 服务器安装中心。加 `--with-worker` 可以同时启动同机执行端，普通任务可在云端完成。
2. 配置 HTTPS 反向代理，将公网入口转发到中心的 `127.0.0.1:8765`。域名需解析到服务器公网地址。公网 IP 入口使用覆盖该 IP、各设备信任的证书。[Caddy 与证书示例](https://github.com/Ann5t/crafting-table/blob/crafting-table-v0.2.3/packaging/linux/INSTALL.md#公网-https-入口)
3. 用服务器之外的设备访问你自己的 `https://worktable.example.com/api/health`，核对 TLS 及 `"ok":true`。Windows 和 Android 使用相同的中心地址与 `owner.key` 管理凭据首次登录，关闭并重开应用验证自动连接。

## 接入独立执行端

仅使用云端时，安装器登记的设备 `center` 已可接单。如果需要调用树莓派上的工具或 Windows 本机软件，可为设备单独配对。客户端登录用的管理凭据和执行端配对文件分别由中心生成。

1. 在云服务器上为每台设备运行一次配对命令。将 `pi4` 换成这台执行设备的唯一 ID，将域名换成自己的中心地址。

   ```sh
   sudo -u crafting-table /usr/local/bin/crafting-table-center --data /var/lib/crafting-table pair pi4 --server https://worktable.example.com --out /var/lib/crafting-table/pi4.device.json
   ```

2. 把专属配对文件私下传到目标设备。在树莓派上解压 ARM64 包，将配对文件放在解压目录，再运行下面的命令。x86-64 Linux 执行端使用相同方法和对应架构的包。

   ```sh
   sudo ./install-server.sh --worker-only --device-config ./pi4.device.json
   systemctl is-active crafting-table-worker
   ```

   Windows 可使用应用安装目录中的执行端。用 `windows` 等独立 ID 的配对文件替换下面的路径。要让它执行需要当前 Windows 用户的任务，用该用户启动并保持执行端运行。

   ```powershell
   & "$env:LOCALAPPDATA\Programs\Crafting Table\crafting-table-worker.exe" "$env:USERPROFILE\windows.device.json"
   ```

3. 在已连接中心的工作台检查设备在线，再从对话输入框旁的选项选择该设备。迁移公网地址时修改已有配对文件的 `server` 并重启执行端，可沿用设备身份和凭据。[Linux 执行端升级与撤销](https://github.com/Ann5t/crafting-table/blob/crafting-table-v0.2.3/packaging/linux/INSTALL.md#独立执行端)

## 云端 Codex 授权

Windows 工作台里的「登录 ChatGPT」为 Windows 本机执行端授权。要由云服务器调用 Codex，在云机发起下文的设备授权，再用 Windows 或手机浏览器完成。其他客户端连到同一个工作台中心即可提交任务和接收结果。

在云机安装官方 Codex CLI，并让 `crafting-table` 服务账号能从 `PATH` 找到 `codex`。在 Ubuntu 或 Debian 可安装 `bubblewrap`，供 Codex 的 Linux 沙箱使用。ChatGPT 设备授权由你在浏览器完成。若账号需要开启设备登录，按官方指引启用。[Codex CLI 安装](https://learn.chatgpt.com/docs/codex/cli) · [OpenAI 设备授权](https://learn.chatgpt.com/docs/auth)

```sh
sudo apt-get install -y bubblewrap
sudo install -d -m 700 -o crafting-table -g crafting-table /var/lib/crafting-table/codex /var/lib/crafting-table/codex-workspace
sudo touch /etc/crafting-table/worker.env
sudo chmod 600 /etc/crafting-table/worker.env
sudoedit /etc/crafting-table/worker.env
```

在环境文件中加入以下两项。若设置已存在，更新对应行。

```ini
CODEX_HOME=/var/lib/crafting-table/codex
CRAFTING_TABLE_CODEX_WORKSPACE=/var/lib/crafting-table/codex-workspace
```

### 可选的云端代理

如果云机访问模型服务需要代理，可以先在云机安装 Clash 的 Mihomo 核心，导入自己的节点配置，并设为随系统启动。例如将混合代理端口设为本机 `127.0.0.1:17890`、`allow-lan: false`，用你自己的配置把 OpenAI 和 ChatGPT 域名走代理。先在云机检查出口。示例在无模型凭据的情况下返回 HTTP 401 表示 API 可达。[Mihomo 开机启动服务](https://wiki.metacubex.one/en/startup/service/) · [监听与端口](https://wiki.metacubex.one/en/config/general/)

```sh
curl --proxy http://127.0.0.1:17890 -sS -o /dev/null -w '%{http_code}\n' https://api.openai.com/v1/models
```

将以下配置加入云机执行端的 `/etc/crafting-table/worker.env`。端口以实际的 Clash 配置为准。`HTTP_PROXY` 和 `HTTPS_PROXY` 供启动的 Codex CLI 使用，`CRAFTING_TABLE_OUTBOUND_PROXY` 供执行端的模型访问和外部检索使用。

```ini
HTTP_PROXY=http://127.0.0.1:17890
HTTPS_PROXY=http://127.0.0.1:17890
NO_PROXY=127.0.0.1,localhost,::1
CRAFTING_TABLE_OUTBOUND_PROXY=http://127.0.0.1:17890
```

### 登录并验证

用执行端的服务身份及同一套环境变量发起登录。依照终端提示，在自己的浏览器打开 OpenAI 的设备登录页并输入一次性代码。

```sh
sudo systemd-run --collect --pty --uid=crafting-table --gid=crafting-table \
  --property=EnvironmentFile=/etc/crafting-table/worker.env \
  /usr/local/bin/crafting-table-worker codex-login --device-auth
sudo systemd-run --collect --pipe --wait --uid=crafting-table --gid=crafting-table \
  --property=EnvironmentFile=/etc/crafting-table/worker.env \
  /usr/local/bin/crafting-table-worker codex-status
sudo systemctl restart crafting-table-worker
```

状态应包含 `"login":"chatgpt"` 和 `"workspace_ready":true`。在 Windows 或 Android 打开新对话，选择 Codex，执行位置保留「自动选择」。用一条短消息检查回执是否显示「中心」与「ChatGPT 订阅计费」。若已有对话关联到其他执行端上的 Codex 会话，该对话会继续使用原执行端。

## 常见连接问题

| 表现 | 检查 |
| --- | --- |
| 公网健康接口打不开 | 核对云服务器的公网 IP 或 DNS、HTTPS 端口、安全组及 Caddy 状态，再在服务器本机访问 `http://127.0.0.1:8765/api/health` 区分反代与中心故障。 |
| HTTPS 证书错误 | 确认证书覆盖客户端填写的域名或 IP，且云机上的 Caddy 进程能正常续期。 |
| 中心可达，应用无法登录 | 核对客户端、中心的版本和中心地址。管理凭据用这台服务器的 `/var/lib/crafting-table/owner.key`。 |
| 设备不在线或缺少能力 | 在该机器检查 `systemctl status crafting-table-worker` 和 `journalctl -u crafting-table-worker -n 50`。确认配对文件的地址能访问，以及设备装有所需的应用或工具。 |
