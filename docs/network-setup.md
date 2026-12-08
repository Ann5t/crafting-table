# 工作台连接与试用

一台自部署的中心供 Windows、Android 和执行设备使用。首次装中心后，把安装器给出的连接码粘贴到新版客户端的「管理凭据或连接码」，点「连接中枢」。旧版可继续分别填写中心地址和管理凭据。[服务器首次部署](../packaging/linux/INSTALL.md#首次部署) · [客户端三步入门](../README.md#从零部署)

## Windows 本机试用

从开始菜单打开「启动本机测试中心」，再打开「工作台」。把启动窗口给出的连接码粘贴到「管理凭据或连接码」。旧版中心地址填 `http://127.0.0.1:8765`，管理凭据使用窗口提示的 `owner.key`。要试一次文件任务，可在对话里附上两页 PDF 并发送「把附件逐页转成 PNG」。实际执行设备需要安装 Poppler。[两页 PDF 样本](https://github.com/Ann5t/crafting-table/blob/crafting-table-v0.2.4/tests/two-pages.pdf)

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

3. 在已连接中心的工作台检查设备在线，再从对话输入框旁的选项选择该设备。迁移公网地址时修改已有配对文件的 `server` 并重启执行端，可沿用设备身份和凭据。[Linux 执行端升级与撤销](https://github.com/Ann5t/crafting-table/blob/crafting-table-v0.2.4/packaging/linux/INSTALL.md#独立执行端)

## 云端 Codex 授权

工作台可以从 Windows 或 Android 发起云端 ChatGPT 登录。浏览器确认后，官方 Codex 把授权保存在云端执行端。连到同一个中心的客户端都可以提交任务和接收结果。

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

### 在客户端登录

保存服务环境后，运行 `sudo systemctl restart crafting-table-worker` 应用配置。更新中心及云端执行端后，在「设置 → 模型连接」选「Codex 订阅」。在「云端 ChatGPT」点「登录 ChatGPT」，复制设备码并打开 OpenAI 授权页。用自己的 ChatGPT 账号登录，输入设备码。若页面提示设备码登录未开启，可在 ChatGPT 的安全设置启用。[OpenAI 设备授权](https://learn.chatgpt.com/docs/auth#login-on-headless-devices)

返回工作台后，从云端 Codex 给出的列表里选择「默认模型」，也可以选「跟随 Codex 默认」。保存后新开对话，执行位置保留「自动选择」。发一条短消息后，回执应显示「中心」与「ChatGPT 订阅计费」。若已有对话关联到其他执行端上的 Codex 会话，该对话会继续使用原执行端。

## 常见连接问题

| 表现 | 检查 |
| --- | --- |
| 公网健康接口打不开 | 核对公网 IP 或 DNS、TCP 443、云安全组及反代状态。在服务器本机访问 `http://127.0.0.1:8765/api/health` 可以先核对中心。 |
| HTTPS 证书错误或连接码尚未显示 | 确认证书覆盖客户端填写的域名或 IP。引导安装可用 `sudo journalctl -u crafting-table-https -n 50` 查看签发情况。证书就绪后运行 `sudo ./install-server.sh --connection-code` 取码。 |
| 中心可达，应用无法登录 | 核对客户端、中心的版本和中心地址。管理凭据用这台服务器的 `/var/lib/crafting-table/owner.key`。 |
| 设备不在线或缺少能力 | 在该机器检查 `systemctl status crafting-table-worker` 和 `journalctl -u crafting-table-worker -n 50`。确认配对文件的地址能访问，以及设备装有所需的应用或工具。 |
