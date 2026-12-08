# 工作台（Crafting Table）

在 Windows 和 Android 上使用同一个工作台。对话、资料和任务由你自己的服务器同步，普通任务优先在云端执行。

## 下载

| 平台 | 安装包 |
|---|---|
| Windows | [0.3.2 x64 安装程序](https://github.com/Ann5t/crafting-table/releases/download/crafting-table-v0.3.2/Crafting-Table-Setup-0.3.2-windows-x64.exe) |
| Android 10 及以上 | [0.3.2 ARM64 签名 APK](https://github.com/Ann5t/crafting-table/releases/download/crafting-table-v0.3.2/Crafting-Table-0.3.2-android-arm64.apk) |
| Linux 云服务器 | [0.3.0 x64 服务包](https://github.com/Ann5t/crafting-table/releases/download/crafting-table-v0.3.0/crafting-table-0.3.0-x86_64-unknown-linux-gnu.tar.gz) · [0.3.0 ARM64 服务包](https://github.com/Ann5t/crafting-table/releases/download/crafting-table-v0.3.0/crafting-table-0.3.0-aarch64-unknown-linux-gnu.tar.gz) |
| 树莓派（64 位系统） | [0.3.0 ARM64 服务包](https://github.com/Ann5t/crafting-table/releases/download/crafting-table-v0.3.0/crafting-table-0.3.0-aarch64-unknown-linux-gnu.tar.gz) · [接入为独立执行端](packaging/linux/INSTALL.md#独立执行端) |

[0.3.2 发布说明](https://github.com/Ann5t/crafting-table/releases/tag/crafting-table-v0.3.2) · [客户端 SHA-256](https://github.com/Ann5t/crafting-table/releases/download/crafting-table-v0.3.2/SHA256SUMS.txt) · [服务包 SHA-256](https://github.com/Ann5t/crafting-table/releases/download/crafting-table-v0.3.0/SHA256SUMS.txt)

## 从零部署

1. **部署中枢。** 在云服务器上解压与机器架构匹配的服务包，运行 `sudo ./install-server.sh --guided`，输入自己的公网域名或 IP。安装器会启动服务、配置 HTTPS 并给出连接码。[部署步骤](packaging/linux/INSTALL.md#首次部署)
2. **安装客户端并连接。** 复制整行连接码，在工作台点「粘贴」，再点「连接中枢」。其他设备使用同一个连接码即可同步。手上只有中枢地址和管理凭据时，点「手动填写」。
3. **在软件里选模型。** 打开「设置 → 模型连接」，选择服务商并保存 API 密钥，或登录 Codex 订阅。可读取模型列表，也可手填模型 ID。聊天选项显示已接入且可执行的连接。

[Windows 本机试用](docs/network-setup.md#windows-本机试用) · [云端 Codex 授权](docs/network-setup.md#云端-codex-授权)

## 助手自动跟进

照常聊天即可。比如聊到还在比较一款手机的价格，助手可以约 45 分钟后在后台复查一次公开优惠。找到会影响你决定的新消息时，助手会带出处发回原对话。关闭客户端后，中心仍能执行这次复查。在侧栏的「助手」可以查看最近进展、返回原对话，以及暂停或恢复待复查的事项。

## Windows 语音输入

在聊天框点麦克风。首次按提示下载约 270 MB 的模型和运行组件，准备好后再点麦克风开始。再次点击将录音转成可编辑的草稿，每段最长 30 秒。SenseVoice 在本机转写，录音仅在转写期间临时存放。Android 可以用系统输入法的语音输入。[SenseVoice 模型](https://huggingface.co/csukuangfj/sherpa-onnx-sense-voice-zh-en-ja-ko-yue-2024-07-17) · [sherpa-onnx 运行组件](https://github.com/k2-fsa/sherpa-onnx/releases/tag/v2.0.3)

## 仓库目录

| 位置 | 用途 |
|---|---|
| [`crates/`](crates) | 客户端和服务端源码。Windows 与 Android 共用客户端，服务端由中心和执行端协作。 |
| [`android/`](android) | Android 启动入口、系统资源、构建与签名。 |
| [`packaging/`](packaging) | Windows 和 Linux 安装包、服务定义与备份工具。 |
| [`tests/`](tests) | 原生版本验收、覆盖升级、旧库迁移和测试样本。 |
| [`docs/`](docs) | [产品与架构](docs/architecture.md)、[连接指南](docs/network-setup.md)、[部署记录](docs/deployment.md)和[验证记录](docs/verification.md)。短 PRD 及其附件留在同一目录。 |

根目录的 `Cargo.toml`、`Cargo.lock` 和 `rust-toolchain.toml` 管理工作区、依赖和工具链。`.github/` 放 CI，`.gitignore` 和 `.gitattributes` 管理 Git 行为，[AGENTS.md](AGENTS.md) 记录开发约定。

## 开发

[构建发布包](docs/architecture.md#构建发布包) · [开发与复验](docs/architecture.md#开发与复验) · [Nexus 1.x 历史源码](https://github.com/Ann5t/crafting-table/tree/archive/nexus-1.x)
