# 工作台（Crafting Table）

用 Windows 或 Android 客户端聊天、传文件。你自己的云服务器负责同步和执行。

## 从零部署

1. **装中枢。** 下载 [Linux x64](https://github.com/Ann5t/crafting-table/releases/download/crafting-table-v0.3.10/crafting-table-0.3.10-x86_64-unknown-linux-gnu.tar.gz) 或 [Linux ARM64](https://github.com/Ann5t/crafting-table/releases/download/crafting-table-v0.3.10/crafting-table-0.3.10-aarch64-unknown-linux-gnu.tar.gz)。把包传到云服务器，放行 TCP 443。在服务器上解压、进入解压目录，运行 `sudo ./install-server.sh --guided`。按提示填公网 IP 或域名，复制给出的整行连接码。 [上传、解压和 HTTPS 的具体操作](packaging/linux/INSTALL.md#首次部署)
2. **装客户端。** 下载 [Windows 安装程序](https://github.com/Ann5t/crafting-table/releases/download/crafting-table-v0.3.10/Crafting-Table-Setup-0.3.10-windows-x64.exe) 或 [Android 安装包（Android 10+、ARM64）](https://github.com/Ann5t/crafting-table/releases/download/crafting-table-v0.3.10/Crafting-Table-0.3.10-android-arm64.apk)。打开工作台，粘贴连接码，点「连接中枢」。其他客户端也用这条码连接。
3. **发第一条消息。** 在「设置 → 模型连接」接入模型，然后新建独立对话。用 ChatGPT 套餐时，打开「Codex 订阅」，点「使用 ChatGPT 登录」，在浏览器为中枢授权一次。 [ChatGPT 套餐授权](docs/network-setup.md#云端-codex-授权)

**需要树莓派执行任务时**，下载 [64 位树莓派服务包](https://github.com/Ann5t/crafting-table/releases/download/crafting-table-v0.3.10/crafting-table-0.3.10-aarch64-unknown-linux-gnu.tar.gz)，按配对和安装步骤接入。设备在线后，在对话选项里选它。 [配对和安装步骤](packaging/linux/INSTALL.md#独立执行端)

[0.3.10 发布页及校验值](https://github.com/Ann5t/crafting-table/releases/tag/crafting-table-v0.3.10) · [覆盖升级](packaging/linux/INSTALL.md#升级中心) · [开发文档](docs/architecture.md) · [功能树](docs/feature-tree.md)
