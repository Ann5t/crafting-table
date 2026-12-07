# 工作台（Crafting Table）

在 Windows 和 Android 上使用同一个工作台。对话、资料和任务由你自己的服务器同步，普通任务优先在云端执行。

## 从零部署

1. **下载安装。** [Windows x64 安装程序](https://github.com/Ann5t/crafting-table/releases/download/crafting-table-v0.2.4/Crafting-Table-Setup-0.2.4-windows-x64.exe) · [Android 签名 APK](https://github.com/Ann5t/crafting-table/releases/download/crafting-table-v0.2.4/Crafting-Table-0.2.4-android-arm64.apk)（Android 10 及以上，ARM64）。
2. **在软件里连接中心。** 打开「工作台」，填入部署时取得的 HTTPS「中心地址」和「管理凭据」，点击「连接中心」。其他设备填同一组信息即可同步。
3. **在软件里选模型。** 打开「设置 → 模型连接」，选服务商，按需保存 API 密钥，再选型号并点「保存默认模型」。中心已经配置好模型时，登录就可以发消息。

第一次搭自己的中心时，在云服务器上装一次 Linux 服务包，取得中心地址和管理凭据，再回到客户端连接。[Linux x64 服务包](https://github.com/Ann5t/crafting-table/releases/download/crafting-table-v0.2.4/crafting-table-0.2.4-x86_64-unknown-linux-gnu.tar.gz) · [Linux ARM64 服务包](https://github.com/Ann5t/crafting-table/releases/download/crafting-table-v0.2.4/crafting-table-0.2.4-aarch64-unknown-linux-gnu.tar.gz) · [服务器首次部署或覆盖升级](packaging/linux/INSTALL.md)

[Windows 本机试用](docs/network-setup.md#windows-本机试用) · [云端 Codex 授权](docs/network-setup.md#云端-codex-授权) · [树莓派与独立执行端](docs/network-setup.md#接入独立执行端) · [0.2.4 发布说明](https://github.com/Ann5t/crafting-table/releases/tag/crafting-table-v0.2.4) · [SHA-256 清单](https://github.com/Ann5t/crafting-table/releases/download/crafting-table-v0.2.4/SHA256SUMS.txt)

## 用 Dot 跟进项目

升级中心和客户端后，在侧栏打开 **Dot**。选一个项目，发一句「帮我跟进热板温差的实测值」。即使关闭客户端，中心仍会检查这个项目接下来写入的资料和结果。有新证据时，Dot 会在同一段对话里附出处回报。可以随时问「你在跟进什么」，或者发「停止跟进热板温差的实测值」。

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
