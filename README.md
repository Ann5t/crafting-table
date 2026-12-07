# 工作台（Crafting Table）

工作台的正式交互入口是 Windows 桌面软件和 Android 应用。一个自有服务端保存对话、模型配置、资料和任务。电脑或边缘设备还可运行执行端，在本机处理并回传结果。

当前开发版本为 **0.2.3**。中心升级可保留已有项目和设备配对，Windows 安装器沿用本机登录。同一签名的新版 Android 应用可覆盖安装 0.2.2 并保留登录。Windows 和 Android 共用 Slint 界面，使用系统文件选择器。[个人设备部署](DEPLOYMENT.md) · [产品与设计基线](PRODUCT-BASELINE.md) · [验收记录](TEST-PLAN.md) · [短 PRD](docs/工作台-产品定义-v0.7.docx)

## 安装原生应用

下表是历史 **0.2.1** 安装包。当前客户端和 Linux 服务包的构建步骤见[开发与复验](#开发与复验)和[手机构建说明](android/README.md)。

| 设备 | 安装包 | 使用方式 |
|---|---|---|
| Windows x64 | [用户级安装程序](https://github.com/Ann5t/crafting-table/releases/download/crafting-table-v0.2.1/Crafting-Table-Setup-0.2.1-windows-x64.exe) | 安装后从开始菜单打开「工作台」。安装程序附带可独立运行的中心和执行端。 |
| 华为 Android 10，arm64 | [0.2.1 签名 APK](https://github.com/Ann5t/crafting-table/releases/download/crafting-table-v0.2.1/Crafting-Table-0.2.1-android-arm64.apk) | 由本人在手机上确认安装。旧版可直接覆盖安装并沿用登录。首次使用时填写与电脑相同的中心地址和管理凭据。 |
| 树莓派 4B，64 位系统 | [ARM64 服务包](https://github.com/Ann5t/crafting-table/releases/download/crafting-table-v0.2.1/crafting-table-0.2.1-aarch64-unknown-linux-gnu.tar.gz) | 在中心登记设备，板上用自己的配对文件启动执行端。 |
| 阿里云 Linux | [x86-64 服务包](https://github.com/Ann5t/crafting-table/releases/download/crafting-table-v0.2.1/crafting-table-0.2.1-x86_64-unknown-linux-gnu.tar.gz) · [ARM64 服务包](https://github.com/Ann5t/crafting-table/releases/download/crafting-table-v0.2.1/crafting-table-0.2.1-aarch64-unknown-linux-gnu.tar.gz) | 用 `uname -m` 确认架构，再按包内说明运行中心与云端执行端。 |

安装文件的完整性可对照 [SHA-256 清单](https://github.com/Ann5t/crafting-table/releases/download/crafting-table-v0.2.1/SHA256SUMS.txt)。本轮使用个人开发签名生成 Android 包，Windows 包为未签名的个人试用构建。

**先在 Windows 试用。** 打开开始菜单里的「启动本机测试中心」，保持其窗口运行。打开「工作台」，在「设置」中连接 `http://127.0.0.1:8765`，管理凭据见 `%LOCALAPPDATA%\Crafting Table\center\owner.key`。这个中心的数据会保存在本机。首次登录后可新建项目或直接发起独立对话。

**使用附件。** 在对话里点回形针图标，用文字说明要做什么。比如选择[两页样本](tests/two-pages.pdf)，写「把附件逐页转成 PNG」，点「发送」。中心会把这类明确的转换指令交给支持 PDF 的执行端，原件和结果都留在同一段对话。也可以选同一个附件，请模型概括内容。执行转换的节点需要 Poppler 中的 `pdfinfo` 和 `pdftoppm`，可以用 `crafting-table-worker --capabilities` 检查 `pdf`。

**使用自己的云中心。** 在自有服务器上解压 Linux 服务包并运行 `sudo sh ./install-server.sh --with-worker`，再把自己的公网 HTTPS 入口转发到中心。Windows 和 Android 首次打开时填写同一个 HTTPS 地址和管理凭据。各执行设备使用自己的配对文件。[网络准备](NETWORK-SETUP.md) · [Linux 安装与配对](packaging/linux/INSTALL.md)

**选择模型。** 在「设置 → 模型连接」填写 DeepSeek 或 MiniMax 的密钥。设置默认连接时，先选服务商，再从该服务商的型号里选择。型号列表可向已配置的服务商刷新。中心加密保存凭据，已配对的执行端凭当前任务取用。输入框的滑杆图标可为这一次请求选择模型和执行位置。云端及设备进程可用 `CRAFTING_TABLE_OUTBOUND_PROXY` 设置自己的公网代理。PDF 转图直接使用 Poppler。

**连接 Codex 订阅。** 在执行设备安装官方 Codex CLI，并为工作台执行端设置 `CRAFTING_TABLE_CODEX_WORKSPACE`，指向该设备上要使用的工作目录。Windows 可复用官方 Codex 应用的登录，也可在「设置 → 模型连接 → Codex 订阅」点「登录 ChatGPT」，在浏览器完成后点「检查登录」。没有桌面的执行设备可在本机运行 `crafting-table-worker codex-login --device-auth` 和 `crafting-table-worker codex-status`。授权保存在执行设备。执行端在线时，其他客户端连到同一个工作台中心并选择 Codex 即可交办。[官方 Codex 登录说明](https://learn.chatgpt.com/docs/auth)

新对话默认进入「独立对话」，可以从对话菜单移入已有项目。项目「资料」由该项目的所有对话共享，可控制 AI 的写入权限和恢复误删文件。归档的对话从日常列表收起，相关的同项目历史可作为 AI 参考。侧栏「搜索」默认检索全部记录，也可限定当前项目。任务可查看执行位置、进度和结果。Dot 根据项目关注项复查资料、任务结果和已添加的 RSS／Atom 订阅，给出原文和下一步。

## 开发与复验

Rust 构建使用 [rust-toolchain.toml](rust-toolchain.toml) 锁定的 1.100.1，开发机和 CI 由 rustup 读取同一份配置。Rust 代码位于 `crates/center`、`crates/worker`、`crates/app` 和 `crates/mobile-platform`。从本目录可以构建 Windows 程序并运行业务回归，Android 的构建与签名见[手机构建说明](android/README.md)。

```powershell
cargo build --locked --release -p crafting-table-center -p crafting-table-worker -p crafting-table-app
python tests/native_e2e.py --center target/release/crafting-table-center.exe --worker target/release/crafting-table-worker.exe
```

接续已有 Codex 会话时，在原执行设备用 `crafting-table-worker codex-bind <工作目录> <会话编号>` 登记该会话。然后在「任务选项」选择 Codex，打开「接续 Codex 会话」填写编号。结果保存实际模型、工作目录和 Git 提交摘要。Windows MATLAB 仿真、GPU 计算和树莓派实测按执行端公布的能力分派，所需工具见[技术方案](TECHNICAL-PLAN.md)。

项目资料支持保存旧版本、按 SHA-256 回查输入与产物，以及流式上传和下载最多 256 MiB 的原件。原件可按任务授权流式交给设备并按版本回存。普通对话附件、正文提取和 MATLAB／树莓派特定的结构化输入以 12 MiB 为限。失败或结果待确认的任务可由本人确认重跑，保留与原任务的关联。

回归在临时目录中运行，使用真实中心、执行端、PDF 工具和本机模型服务。传入 `--nexus <nexusd.exe 路径>` 可验证对旧版设备清单的只读兼容。资料接力、代理断线、Python 迁移和备份恢复的入口见[验收记录](TEST-PLAN.md)。

Linux 归档以 glibc 2.28 为目标。开发环境准备好两种 Rust Linux 目标、Zig 和 cargo-zigbuild 后，从本目录运行以下命令即可重建。打包脚本使用 Python 3.11 或更高版本。

```sh
cargo zigbuild --locked --release -p crafting-table-center -p crafting-table-worker --target x86_64-unknown-linux-gnu.2.28 --target aarch64-unknown-linux-gnu.2.28
python packaging/linux/build-archives.py --target-dir target
```

<details>
<summary>早期 Python 网页原型的运行与回归说明</summary>

## 启动 Python 参考原型

Windows 需已安装 Python 3.12。双击本目录中的 `start-windows.cmd` 即可创建虚拟环境、安装依赖并打开浏览器。首次安装依赖需要联网。也可在本目录手动启动。

```powershell
python -m venv .venv
.\.venv\Scripts\python.exe -m pip install -r requirements.txt
.\.venv\Scripts\python.exe server.py start --open
```

Linux 可用 `python3 -m venv .venv` 创建环境，再用 `.venv/bin/python` 执行相同的安装和启动命令。默认入口是 `http://127.0.0.1:8765`。在其他浏览器登录时使用服务端的 `state/owner.key`。对话、任务及文件保存在同目录的 `desk.sqlite3`。云端或手机接入应通过自己的 HTTPS 入口转发到服务端。

## 试一次 PDF 转图片

在浏览器点 **PDF 转图片**，选 `tests/two-pages.pdf`，保留 **自动选择** 并点 **发送**。这个任务只用 PDF 工具，可以直接关闭页面。在另一个浏览器登录同一中心，从 **最近对话** 打开该任务，即可预览每页 PNG 或下载压缩包。样例第 1 页为红色，第 2 页为蓝色。

## 接入执行设备

在项目中的操作与独立对话使用同一套已授权的执行设备。

先在服务端登记设备。下面的命令可在本机第二个终端演练。

```powershell
.\.venv\Scripts\python.exe server.py pair test-node --out test-node.device.json
.\.venv\Scripts\python.exe runner.py test-node.device.json
```

接入另一台物理设备时，在登记命令末尾加上 `--server https://你的中心域名`。将本目录的程序和这台设备专属的配对文件复制到设备，在其 Python 环境安装同一份依赖，再运行 `runner.py`。配对文件只授予领取和回报本设备任务的权限。管理凭据由本人保管。

**自动选择** 优先在中心执行，中心缺少所需工具或 AI 连接时，选择能执行且在线的设备。也可在 **执行位置** 指定设备。任务会等到该设备上线并具备所需能力。回传中断时，执行端会在本地暂存结果，恢复连接后回报。执行中失联且没有结果时，界面显示待确认。

## 接入模型

在实际发出模型请求的服务端或设备进程中设置相应环境变量，然后启动该进程。DeepSeek 使用 `CRAFTING_TABLE_DEEPSEEK_KEY`，MiniMax 使用 `CRAFTING_TABLE_MINIMAX_KEY`。目前分别连接 DeepSeek 官方 API 和 MiniMax 国内 API。密钥由对应进程本地读取。

在任一管理客户端点 **AI 连接**，填入账号可用的模型 ID 并保存默认连接。发送前可改选执行位置或连接。选中具体连接后，可在 **本次模型 ID** 指定一次性模型，发出后恢复默认。另一台设备续聊时会收到这段对话已完成的文字上下文。结果中可查看执行设备、模型及服务商返回的请求编号。遇到额度或授权错误，任务显示原因，由你决定是否再发起。

## 在项目里共享资料

1. 点 **新建项目**，打开 **资料**，可一次选多份文件上传，每份上限 12 MiB。点击 **对话** 或在另一台设备进入同一项目，即可提问。项目内所有对话和分派到设备上的任务共用这个目录。
2. 对话可按需检索和读取资料，回复下的 **查阅资料** 可打开相应原件。开发版能从可复制文字的 PDF、DOCX、TXT、Markdown、CSV 等提取正文。当前每份最多提取 18 万字符，PDF 最多取前 100 页。图片、录音、扫描 PDF 等保存原件，标为 **仅原件**。
3. 在项目对话里可直接要求 AI “根据两份资料写一份核对笔记存回项目”。项目默认允许 AI 按你的要求新建笔记、重命名和移入回收站。关闭 **允许项目 AI 整理资料** 后，读权限保留，后续写操作立即停止。项目设置跨端同步，所选模型需支持工具调用。
4. **移到回收站** 后，文件立即退出该项目的检索和读取范围。可恢复，也可在回收站彻底删除原件。历史对话保留已说过的话和当时查阅的资料名。

Dot 的首版方案是从项目对话和资料识别未决问题，遇到新材料、任务结果或到了复查时间，再查项目内和已授权的外部来源。有新证据能填补缺口或揭示相关机会才发消息，并附上原文位置。重复线索合并，无需回复，归档后仍可找回。后台发现与主动推送仍在设计阶段。

## 复验

```powershell
.\.venv\Scripts\python.exe tests/smoke.py
```

测试启动临时中心和独立设备进程，实际转换两页 PDF，检查图片顺序、像素和摘要，并验证重复提交、断线回传及中心重启。模型部分使用本机模拟服务，核对请求发自哪个进程、使用了哪个模型、上下文是否连续。增加 `--browser-python <已安装 Playwright 的 Python>` 可验证手机视口提交并关闭页面后，在全新电脑会话下载结果。可用 `--browser-exe <Edge 或 Chromium 路径>` 指定浏览器。

以上 Python 原型使用 Windows 本机的独立进程和浏览器会话验收。原生版本的结果见[验收记录](TEST-PLAN.md)。

</details>

## 历史版本

[Nexus 1.x 源码](https://github.com/Ann5t/crafting-table/tree/archive/nexus-1.x) · [Nexus 1.1.8 安装包](https://github.com/Ann5t/crafting-table/releases/tag/v1.1.8)
