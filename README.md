# 工作台（Crafting Table）

工作台是一套自部署的跨设备应用。Windows 和 Android 客户端用来处理对话、项目资料和任务。中心保存记录，并把需要专用软件或硬件的任务交给对应设备。

## 开始使用

本分支对应 0.2.3，试用版本的部署与实测见[部署记录](docs/deployment.md)。

- [0.2.1 发布包](https://github.com/Ann5t/crafting-table/releases/tag/crafting-table-v0.2.1)包含 Windows 安装程序、Android 签名 APK、Linux x64 和 ARM64 服务包，以及 SHA-256 清单。
- 在 Windows 上试用时，从开始菜单打开「启动本机测试中心」。工作台连接 `http://127.0.0.1:8765`，管理凭据见中心窗口提示的 `owner.key`。
- [安装自有中心](packaging/linux/INSTALL.md)后，按[连接指南](docs/network-setup.md)让客户端使用同一个中心地址。各执行端使用自己的配对文件。

打开对话即可发消息或添加附件。可用[两页 PDF 样本](tests/two-pages.pdf)试一次「把附件逐页转成 PNG」，执行设备需安装 Poppler。项目资料由该项目的对话共享，归档记录可搜索。模型连接、Codex 和设备分派的细节见[产品与架构](docs/architecture.md)。

## 仓库目录

| 位置 | 用途 |
|---|---|
| [`crates/`](crates) | Rust 源码。中心、执行端、共享客户端和移动平台适配各有一个 crate。 |
| [`android/`](android) | Android 启动入口、系统资源、构建与签名。 |
| [`packaging/`](packaging) | Windows 和 Linux 安装包、服务定义与备份工具。 |
| [`tests/`](tests) | 原生版本验收、覆盖升级、旧库迁移和测试样本。 |
| [`docs/`](docs) | [产品与架构](docs/architecture.md)、[连接指南](docs/network-setup.md)、[部署记录](docs/deployment.md)和[验证记录](docs/verification.md)。短 PRD 及其附件留在同一目录。 |
| [`legacy/python/`](legacy/python/README.md) | 可运行的 Python 网页原型和配套测试，用于旧版行为对照及迁移复验。 |

根目录的 `Cargo.toml`、`Cargo.lock` 和 `rust-toolchain.toml` 管理工作区、依赖和工具链。`.github/` 放 CI，`.gitignore` 和 `.gitattributes` 管理 Git 行为，[AGENTS.md](AGENTS.md) 记录开发约定。

## 开发与复验

执行原生回归前安装 Python 3 和 Poppler。以下命令从仓库根目录运行。

```sh
cargo build --workspace --release --locked
python tests/native_e2e.py
```

[Android 构建与签名](android/README.md) · [Linux 发布构建](docs/architecture.md#构建发布包) · [验证记录](docs/verification.md) · [Nexus 1.x 历史源码](https://github.com/Ann5t/crafting-table/tree/archive/nexus-1.x)
