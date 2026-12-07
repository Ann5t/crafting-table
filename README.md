# 工作台（Crafting Table）

工作台是一套自部署的跨设备应用。你在自己的服务器上运行中心，Windows 和 Android 共用对话、项目资料与任务记录。普通任务优先由云端执行，也可以把需要本机软件或硬件的任务交给配对设备。

## 从零部署

最小配置是一台有公网 IP 的 Linux 云服务器，再加一台 Windows 电脑或 Android 手机。以阿里云 ECS 的 Ubuntu 或 Debian 为例，云端安装**中心和同机执行端**。中心存数据，同机执行端跑任务。树莓派和其他执行端可以以后再加。

### 1. 准备安装包和服务器

从同一个 **0.2.3 正式发布**下载各端安装包。Linux 用 `uname -m` 确认架构。下载后可用本版 SHA-256 清单核对文件。[0.2.3 发布说明](https://github.com/Ann5t/crafting-table/releases/tag/crafting-table-v0.2.3) · [下载 SHA-256 清单](https://github.com/Ann5t/crafting-table/releases/download/crafting-table-v0.2.3/SHA256SUMS.txt)

| 安装位置 | 直接下载 |
| --- | --- |
| 云服务器或 Linux 执行端，`x86_64` | [Linux x64 服务包](https://github.com/Ann5t/crafting-table/releases/download/crafting-table-v0.2.3/crafting-table-0.2.3-x86_64-unknown-linux-gnu.tar.gz) |
| 树莓派或 Linux 执行端，`aarch64` | [Linux ARM64 服务包](https://github.com/Ann5t/crafting-table/releases/download/crafting-table-v0.2.3/crafting-table-0.2.3-aarch64-unknown-linux-gnu.tar.gz) |
| Windows x64 | [Windows 安装程序](https://github.com/Ann5t/crafting-table/releases/download/crafting-table-v0.2.3/Crafting-Table-Setup-0.2.3-windows-x64.exe) |
| Android 10 及以上，ARM64 | [Android 签名 APK](https://github.com/Ann5t/crafting-table/releases/download/crafting-table-v0.2.3/Crafting-Table-0.2.3-android-arm64.apk) |

在云控制台确认实例公网 IP、SSH 用户和登录方式。安全组与系统防火墙放行公网 TCP **443**。使用域名和下文的自动签证书示例时，再放行 TCP **80**，并把域名的 A 记录指向公网 IPv4。SSH 使用你实际配置的端口，中心的 `8765` 只在云机本地监听。[阿里云安全组入方向规则](https://www.alibabacloud.com/help/zh/ecs/user-guide/start-using-security-groups)

### 2. 在云服务器安装中心和执行端

用自己的 SSH 用户和公网 IP 替换例子中的 `ubuntu@203.0.113.10`。以下用 x86-64 包举例。先在下载目录上传，再登录云服务器。

```sh
scp ./crafting-table-0.2.3-x86_64-unknown-linux-gnu.tar.gz ubuntu@203.0.113.10:~/
ssh ubuntu@203.0.113.10
```

接下来的命令在云服务器运行。`poppler-utils` 用于 PDF 转图，可以直接用来验证任务执行。

```sh
sudo apt-get update
sudo apt-get install -y ca-certificates curl python3 poppler-utils
tar -xzf ~/crafting-table-0.2.3-x86_64-unknown-linux-gnu.tar.gz
cd ~/crafting-table-0.2.3-x86_64-unknown-linux-gnu
sudo ./install-server.sh --with-worker
systemctl is-active crafting-table-center crafting-table-worker
curl -fsS http://127.0.0.1:8765/api/health
```

两项服务应显示 `active`，健康检查应返回 `"ok":true` 和 `"service":"crafting-table"`。安装器会登记同一台云机上的执行设备 `center`，并设置服务开机启动。

### 3. 给云中心配置公网 HTTPS

在云机安装 Caddy。编辑 `/etc/caddy/Caddyfile`，把来自公网的请求转发到 `127.0.0.1:8765`。有域名时，用自己的域名替换下面的示例。[Caddy 的 Debian 和 Ubuntu 安装方法](https://caddyserver.com/docs/install#debian-ubuntu-raspbian)

```caddyfile
worktable.example.com {
    reverse_proxy 127.0.0.1:8765
}
```

只有公网 IP 时，使用 Caddy 2.11 或以上版本，为自己的 IP 申请受客户端信任的证书。配置示例使用 Let's Encrypt 短效证书，经 TCP 443 完成验证和续期。[公网 IP 证书与 Caddy 配置](packaging/linux/INSTALL.md#公网-https-入口)

```sh
sudo caddy validate --config /etc/caddy/Caddyfile
sudo systemctl enable --now caddy
sudo systemctl reload caddy
```

在云机之外访问 `https://worktable.example.com/api/health`，将域名替换成自己的域名或 HTTPS 公网 IP。浏览器应正常打开，无证书错误，并返回 `"ok":true`。后续填写的「中心地址」是 `https://worktable.example.com` 或 `https://203.0.113.10` 这样的站点地址。

### 4. 在 Windows 和 Android 登录

在云服务器读取中心生成的管理凭据。将文件里的值私下填到自己的客户端，这份凭据可以管理整个中心。

```sh
sudo cat /var/lib/crafting-table/owner.key
```

| 设备 | 安装与连接 |
| --- | --- |
| **Windows** | 运行 Windows 安装程序。从开始菜单打开「工作台」，填写公网「中心地址」和「管理凭据」，点击「连接中心」。 |
| **Android** | 在手机上打开下载的 ARM64 APK。如果系统询问，允许当前来源安装该 APK。打开「工作台」，填写同一个公网地址和管理凭据，点「连接中心」。 |

第二台设备用相同的地址和凭据即可同步。应用会保存已验证的连接，关闭后重开即可自动连接。更换地址时到「设置 → 中心连接」修改。仅在 Windows 本机试用时，可以从开始菜单打开「启动本机测试中心」，客户端用 `http://127.0.0.1:8765` 和该窗口提示的本机管理凭据。

### 5. 跑通第一个任务

打开新对话，附上[两页 PDF 样本](tests/two-pages.pdf)，发送「把附件逐页转成 PNG」。执行位置保留「自动选择」。成功后回执应显示生成了两张图片，执行设备显示为「中心」。在另一台已登录的设备打开同一对话，应能看到回执并下载结果。

- **DeepSeek 或 MiniMax** 在「设置 → 模型连接」选择服务商并保存 API 密钥，点击「更新型号」，选中默认型号后点击「保存默认模型」。发一条短消息，在回执确认执行位置。
- **ChatGPT 订阅** 可以在云端执行设备上登录官方 Codex 一次。登录后，连到同一个中心的客户端可以选择 Codex。若云机需要 Clash 等代理，在云机为执行端设置出口。通过输入框旁的选项可为单次请求选择模型和执行设备。[云端 Codex 授权与代理配置](docs/network-setup.md#云端-codex-授权)
- **树莓派、Linux 或 Windows 执行端** 按设备生成配对文件。安装执行端并确认在线后，可在任务选项手动选择它。[独立执行端安装和配对](docs/network-setup.md#接入独立执行端)

中心的项目、对话、附件和设备信息保存在 `/var/lib/crafting-table`。升级或迁移前可以使用安装包自带的备份工具。[Linux 升级与备份](packaging/linux/INSTALL.md) · [首次连接与故障检查](docs/network-setup.md)

## 从源码构建

从本页对应的分支或发布标签取得源码。云端、Windows、Android 都使用同一份源码版本。以下命令在仓库根目录运行。

**Linux 服务包**需要 Rustup、Zig 和 Python 3.11 或更新版本。安装 Rust 的两种 Linux 目标后，用仓库的打包脚本在 `dist/` 生成 x86-64 和 ARM64 包。[Rust 安装](https://rustup.rs/) · [Zig 下载](https://ziglang.org/download/)

```sh
rustup target add x86_64-unknown-linux-gnu aarch64-unknown-linux-gnu
cargo install cargo-zigbuild --locked
cargo zigbuild --locked --release -p crafting-table-center -p crafting-table-worker --target x86_64-unknown-linux-gnu.2.28 --target aarch64-unknown-linux-gnu.2.28
python3 packaging/linux/build-archives.py --target-dir target
```

**Windows 安装程序**在 Windows x64 上构建。安装 Rustup、Visual Studio C++ 生成工具和 Inno Setup。让 `ISCC.exe` 在 PowerShell 的 `PATH` 中可用，执行以下命令后在 `dist/` 取得安装程序。[Inno Setup 下载](https://jrsoftware.org/inno-setup/downloads)

```powershell
cargo build --release --locked -p crafting-table-app -p crafting-table-center -p crafting-table-worker
$buildDir = (Resolve-Path .\target\release).Path
ISCC.exe "/DBuildDir=$buildDir" .\packaging\windows\crafting-table.iss
```

**Android APK**使用仓库脚本构建，并用你自己的签名密钥签名。按说明准备 JDK、SDK 和 NDK，在 `dist/` 取得 ARM64 APK。[Android 构建与签名](android/README.md#在-windows-重建)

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
