# 工作台连接与试用

一台自部署的中心供 Windows、Android 和执行设备使用。首次装中心后，把安装器给出的连接码粘贴到新版客户端的「管理凭据或连接码」，点「连接中枢」。旧版可继续分别填写中心地址和管理凭据。[服务器首次部署](../packaging/linux/INSTALL.md#首次部署) · [客户端三步入门](../README.md#从零部署)

## Windows 本机试用

从开始菜单打开「启动本机测试中心」，再打开「工作台」。把启动窗口给出的连接码粘贴到「管理凭据或连接码」。旧版中心地址填 `http://127.0.0.1:8765`，管理凭据使用窗口提示的 `owner.key`。要试一次文件任务，可在对话里附上两页 PDF 并发送「把附件逐页转成 PNG」。实际执行设备需要安装 Poppler。[两页 PDF 样本](https://github.com/Ann5t/crafting-table/blob/crafting-table-v0.2.4/tests/two-pages.pdf)

## 接入独立执行端

仅使用云端时，安装器登记的设备 `center` 已可接单。

**Windows 本机执行。** Windows 客户端和中枢升级后，打开「设置 → 设备 → 启用本机执行端」。上线后，同一中枢的其他客户端也能在对话选项里选它。关闭窗口会收进托盘，执行端继续接单。

树莓派、其他 Linux 设备和独立运行的 Windows 执行进程可用下列命令配对。客户端管理凭据和执行端配对文件各自保存。

1. 在云服务器上为每台设备运行一次配对命令。将 `pi4` 换成这台执行设备的唯一 ID，将域名换成自己的中心地址。

   ```sh
   sudo -u crafting-table /usr/local/bin/crafting-table-center --data /var/lib/crafting-table pair pi4 --server https://worktable.example.com --out /var/lib/crafting-table/pi4.device.json
   ```

2. 把专属配对文件私下传到目标设备。在树莓派上解压 ARM64 包，将配对文件放在解压目录，再运行下面的命令。x86-64 Linux 执行端使用相同方法和对应架构的包。

   ```sh
   sudo ./install-server.sh --worker-only --device-config ./pi4.device.json
   systemctl is-active crafting-table-worker
   ```

   需要独立启动 Windows 执行进程时，使用应用安装目录中的执行端。用 `windows` 等独立 ID 的配对文件替换下面的路径。要让它执行需要当前 Windows 用户的任务，用该用户启动并保持执行端运行。

   ```powershell
   & "$env:LOCALAPPDATA\Programs\Crafting Table\crafting-table-worker.exe" "$env:USERPROFILE\windows.device.json"
   ```

3. 在已连接中心的工作台检查设备在线，再从对话输入框旁的选项选择该设备。迁移公网地址时修改已有配对文件的 `server` 并重启执行端，可沿用设备身份和凭据。[Linux 执行端升级与撤销](https://github.com/Ann5t/crafting-table/blob/crafting-table-v0.2.4/packaging/linux/INSTALL.md#独立执行端)

## 云端 Codex 授权

在 Windows 或 Android 打开「设置 → 模型连接 → Codex 订阅」，点「使用 ChatGPT 登录」，在系统浏览器完成 OpenAI 授权。返回工作台后，可以选择此套餐列出的模型。中枢保存授权并发起模型请求，所选执行端在对话工作目录中处理文件和命令。同一个中枢的客户端共用这条模型连接。 [OpenAI 登录说明](https://developers.openai.com/siwc/token-sharing-open-source/sign-in)

首次连入的模型可作为新对话默认。发一条短消息后，可在回复回执查看所用模型与「ChatGPT 订阅计费」。同一个中枢使用一套共享授权，可以在模型连接里重新登录或断开。已有工作台对话的消息和资料仍在中枢，原 Codex CLI 会话需要在原设备的官方 Codex 中查看。

### 可选的云端代理

如果云机访问模型服务需要代理，可以先在云机安装 Clash 的 Mihomo 核心，导入自己的节点配置，并设为随系统启动。例如将混合代理端口设为本机 `127.0.0.1:17890`、`allow-lan: false`，用你自己的配置把 OpenAI 和 ChatGPT 域名走代理。先在云机检查出口。示例在无模型凭据的情况下返回 HTTP 401 表示 API 可达。[Mihomo 开机启动服务](https://wiki.metacubex.one/en/startup/service/) · [监听与端口](https://wiki.metacubex.one/en/config/general/)

```sh
curl --proxy http://127.0.0.1:17890 -sS -o /dev/null -w '%{http_code}\n' https://api.openai.com/v1/models
```

将以下配置加入云机的 `/etc/crafting-table/center.env`，再运行 `sudo systemctl restart crafting-table-center`。端口以实际代理配置为准。已有执行端的其他模型连接仍由 `worker.env` 配置。

```ini
CRAFTING_TABLE_OUTBOUND_PROXY=http://127.0.0.1:17890
```

## 常见连接问题

| 表现 | 检查 |
| --- | --- |
| 公网健康接口打不开 | 核对公网 IP 或 DNS、TCP 443、云安全组及反代状态。在服务器本机访问 `http://127.0.0.1:8765/api/health` 可以先核对中心。 |
| HTTPS 证书错误或连接码尚未显示 | 确认证书覆盖客户端填写的域名或 IP。引导安装可用 `sudo journalctl -u crafting-table-https -n 50` 查看签发情况。证书就绪后运行 `sudo ./install-server.sh --connection-code` 取码。 |
| 中心可达，应用无法登录 | 核对客户端、中心的版本和中心地址。管理凭据用这台服务器的 `/var/lib/crafting-table/owner.key`。 |
| 设备不在线或缺少能力 | 在该机器检查 `systemctl status crafting-table-worker` 和 `journalctl -u crafting-table-worker -n 50`。确认配对文件的地址能访问，以及设备装有所需的应用或工具。 |
