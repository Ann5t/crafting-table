# 工作台产品与架构

工作台的详细需求见[短 PRD](工作台-产品定义-v0.7.docx)。安装从[仓库首页](../README.md)开始，开发检查和实测按[开发约定](../AGENTS.md)与[验证记录](verification.md)执行。

## 产品与交互

本人从手机或电脑的工作台应用交办工作，换设备仍能接着做，并查清每个结论用了什么资料、在哪台设备上产出。自部署的工作台中心集中保存对话、项目资料、任务和成果记录。Windows、树莓派及其他获授权设备可按任务补充专用软件、实测环境、CPU、GPU 与存储容量。应用和执行设备通过部署者提供的公网 HTTPS 地址连接同一中心。

| 使用目的 | 产品行为 |
|---|---|
| 随手办事 | 在普通对话里提问或添加附件，写明希望模型或工具完成的工作。耗时任务提交后可以关闭应用，从原对话取回结果。 |
| 推进项目 | 同一项目有多段对话和一份共享资料池。本人可增删、改名，AI 按授权读取、引用或整理。保留版本、来源、运行记录与产物去向。普通对话可归到已有项目。 |
| 跨设备执行 | 云端能做的就地处理。专用任务分派到 Windows 的已有工作会话或板上实际环境。执行设备可直接请求获授权模型，断线后补报。 |
| 掌握模型和费用 | 中心管理默认连接，单次可指定模型和执行位置。分别记录请求发起设备、所用模型与计费来源。DeepSeek、MiniMax 接 API，ChatGPT 套餐通过中枢授权，从账号开放的列表选择模型。 |
| 回顾与主动发现 | 归档、跨项目检索、时间线可找回原始问题和依据。助手围绕未决问题推送有出处且有新意的线索，重复内容保持安静。 |

浅暖白底、深灰中文正文、舒适字号与留白，接近 Codex 的阅读习惯。普通正文用比例字体，等宽字体留给代码。桌面左侧是项目和最近对话，正文与底部输入框对齐，执行设备在「任务选项」中选择。桌面可在对话旁查看依据与产物。桌面宽窄窗口使用同一套字号，正文默认 16 逻辑像素。手机用单列，正文默认 15 逻辑像素，跟随系统字号。输入区和附件动作靠近底部，按钮保留至少 48 逻辑像素的触摸高度。上传、断网、失败与完成有明确反馈，新增结果保留正在阅读的位置。切换项目或重开应用时，可继续编辑本机保存的文字草稿。常用按钮直接描述动作，任务选项有单次变更时会显示提示。[0.1.2 桌面参考图](screenshots/工作台-Windows.png) · [0.1.2 手机参考图](screenshots/工作台-360px.png)

## 已交付的实现

| 部件 | 职责 |
|---|---|
| 中心 | `crafting-table-center` 通过 axum 提供 API，SQLite 保存项目、会话、设备、租约和归档状态，文件按 SHA-256 存放。记录资料版本、任务前因后果、归档来源和结果的后续用途。模型密钥加密保存，登记设备按任务取用。 |
| 执行端 | `crafting-table-worker` 主动向中心领取本机任务，执行中单独续约并保存回执。中枢可同时处理多段独立的普通对话。同一段对话在同一执行端按顺序处理，科研、PDF 转图、后台复查和允许写工作区的 Codex 任务独占执行。支持 Poppler、DeepSeek、MiniMax、Codex 原会话、MATLAB CPU 仿真与 GPU FFT、ARM 温度实测和存储接力。通过 `nexus-devices` 可只读查看 Nexus 1.1.8 设备。 |
| 聊天的设备工具 | 聊天模型可以调用 `get_device_info`。该操作在本次选中的执行端运行，读取设备编号、系统、架构、逻辑 CPU 和系统提供的硬件型号。ChatGPT 套餐直连使用函数工具，既有 Codex CLI 路径通过 MCP 提供相同操作。设备查询只接受空参数。 |
| 工作目录工具 | 手动登记的目录由执行端核验，文件读写以目录句柄为边界。Linux 和 Windows 手动登记目录的 Bash 用 Bubblewrap，后者经 WSL 2。「当前对话」目录按配对和对话编号生成。Linux 配对文件旁保存对话目录，Windows 的 cmd 和 PowerShell 用 AppContainer 执行。Windows 执行端也提供独立 Edge 会话和本机窗口操作，窗口授权随本轮结束。工具经 API 函数调用或 Codex MCP 暴露，回执由中枢按原任务租约核验。 |
| 文件搜索与补丁 | 搜索支持路径通配符和可选正文正则，结果附行号，并限制扫描及返回字节。补丁按原文唯一匹配，确认同一文件的所有改动后原子保存。 |
| 持久终端 | 同一配对、目录和对话复用一个隔离进程。Linux 使用 Bubblewrap 中的 Bash，Windows 原生使用 AppContainer 中的 PowerShell。关闭、命令停止、空闲回收或执行端退出会释放会话。独立 Codex CLI 的 MCP 进程生命周期由 CLI 管理。 |
| 子代理 | API 模型和 ChatGPT 套餐直连可在普通聊天内按需委派。子代理沿用本轮模型、执行端和租约，拥有单独任务说明与工具范围。默认查阅，明确委派时可在工作目录编辑和跑单次命令。中枢保存状态和结果，客户端在原对话查看与停止。 |
| 原生界面 | Slint 负责桌面和移动布局，Windows 使用原生文件对话框与 DPAPI，Android 使用系统文档选择器和 Keystore。客户端在系统保护下保存连接凭据，应用带上状态游标来读取有变更的区段。桌面在对话旁展示证据，手机使用单列布局并跟随系统字号。 |
| 工作台助手 | 普通对话和项目对话都可以在有待定事项时自动触发一次后台复查。原对话收到有新依据的消息和可打开的出处，Windows 和 Android 同步消息及已读状态。早期已登记的项目跟进仍能接收项目证据。 |

资料原件最多 256 MiB，可由应用或设备分块上传、流式下载。对话附件、正文提取和专用科研工具的结构化输入上限为 12 MiB。每个 PDF 最多 100 页，转换输出上限 40 MiB。自 0.2.1 起，客户端统一用对话附件提交原件。中心将明确的逐页转图指令匹配到本机工具，并保留旧版专用任务格式以继续查看、派发和重跑历史任务。

## 部署分工

| 位置 | 工作台承担的工作 |
|---|---|
| 自部署服务器 | 运行唯一的中心，通过部署者配置的公网 HTTPS 入口为各应用提供数据。保存项目、对话、资料版本和任务记录。云端问答、资料检索和工具任务直接在这里执行。 |
| Windows 电脑 | 安装工作台桌面软件，从开始菜单或桌面图标打开独立窗口。需要运行专用软件时启用本机执行端，记录已有会话、工作目录、输入版本和结果。 |
| 树莓派 4B | Rust 执行端负责 ARM 平台的实测，默认同时运行一项设备任务。发布前确认操作系统用户空间架构、内存和可用接口，再选 arm64 或 armhf 构建。 |
| 手机 | 安装签名 APK，点工作台图标进入项目、对话和资料。使用系统文件选择器上传原件、保存成果。在 Android 真机上分别用 Wi‑Fi 和移动数据验收，USB 只用于开发调试。 |

首次启动的中心地址为空。部署者提供带可信证书的 HTTPS 域名或 IP 地址。中心校验管理凭据和可撤销的设备凭据，每台执行端只领取自己的任务与获准的项目文件。

## 部署入口

先安装中心并配置公网 HTTPS 反向代理，再从另一张网络检查健康接口。客户端首次启动时填写完整 HTTPS 地址和管理凭据。需要承担任务的设备通过独立的设备配对文件接入。外部探测由选定的执行节点发起，服务端点和代理地址可配置。[公网部署](network-setup.md)

## 客户端与发布包

客户端从首次打开到各项操作的路径，以及手机和 Windows 的差异，见[功能树](feature-tree.md)。

Rust + Slint 直接绘制应用窗口。Windows 和 Android 共用对话、资料、任务状态和 HTTPS 客户端。手机采用单列，桌面并排显示项目导航与工作区。中心与执行端使用独立的 Cargo 包。[Slint 平台说明](https://slint.dev/faqs) · [Slint Android 构建文档](https://docs.slint.dev/latest/docs/slint/guide/platforms/mobile/android/)

执行画面由 Windows 执行端按工具动作捕获。执行端携带当前任务租约上传有大小限制的 JPEG，客户端从原对话读取。中枢将画面短时保存在内存里，客户端关闭面板即停止读取。查看面板支持停止任务，实际控制仍通过该轮获授权的工具。

| 发布对象 | 构建和运行方式 | 首次启动与平台差异 |
|---|---|---|
| Windows x64 | `x86_64-pc-windows-msvc`，交付用户级安装包（.exe），附可选本机执行端。 | 登录后可启用执行端。需要操作桌面软件的任务在当前交互用户会话运行，锁屏和注销分别实测。桌面应用使用系统文件对话框。 |
| Android 10、arm64 | `aarch64-linux-android`，交付签名 APK。开发机使用 SDK、NDK 和签名工具，用户安装已构建的包。 | 应用声明 `android.permission.INTERNET`，用系统文档选择器读写授权文件。退出应用后由中心继续已提交任务，重开按游标补读。升级沿用应用标识和签名。 |
| 自部署 Linux | 按实际用户空间选 `x86_64-unknown-linux-gnu` 或 `aarch64-unknown-linux-gnu`，发布对应归档与 systemd 服务。 | 中心监听本机 `127.0.0.1:8765`，部署者使用公网 HTTPS 反向代理转发。 |
| 树莓派 4B | Raspberry Pi OS 的 `arm64` 用 `aarch64-unknown-linux-gnu`，32 位 `armhf` 用 `armv7-unknown-linux-gnueabihf`。无界面执行端作为 systemd 服务。 | 安装与用户空间架构及 libc 兼容的包。服务使用独立设备凭据、任务目录和所需的硬件权限。 |

Windows 与 Android 的平台适配层负责文件选择和凭据保护。Windows 可用当前用户的 DPAPI，Android 用 Keystore 中的密钥加密应用私有目录里的凭据。首个可安装样包先验中文输入法、文件选取、系统字体缩放和后台返回。macOS、iOS 的安装包待有对应签名与真机环境后另验。[Windows DPAPI](https://learn.microsoft.com/en-us/windows/win32/api/dpapi/nf-dpapi-cryptprotectdata) · [Android Keystore](https://developer.android.com/privacy-and-security/keystore) · [Android 系统文件选择器](https://developer.android.com/training/data-storage/shared/documents-files) · [Windows 交互式服务限制](https://learn.microsoft.com/en-us/windows/win32/services/interactive-services)

构建 Windows 包使用 MSVC 和 Windows SDK，随包提供选定渲染器及应用确需的运行库。构建 Android 包时为 Rust 添加 `aarch64-linux-android` 目标，准备 JDK、Android SDK Platform、Build Tools、NDK 和 ADB，按 Slint 的 Android 流程生成并签名 release APK。清单的最低 API 需覆盖手边的 Android 10（API 29）。Linux 归档在兼容目标系统的环境构建，再到云机和板上用实际服务账号运行。记录每个产物的目标、版本和校验值。[Slint Android 打包](https://docs.slint.dev/latest/docs/slint/guide/platforms/mobile/android/) · [Rust 目标平台](https://doc.rust-lang.org/rustc/platform-support.html)

## 中心连接与任务出网

手机、电脑和执行端通过配置的 HTTPS 地址访问中心，传输调度信息、项目文件和执行结果。应用使用系统 DNS 和可信证书验证。使用回环 HTTP 测试时，`localhost` 只解析到回环地址。

模型调用和外部检索走实际执行设备的出口。需要显式使用代理时，给对应进程设置 `CRAFTING_TABLE_OUTBOUND_PROXY`。代理失败由任务报告，项目访问和执行端心跳继续使用中心连接。

## Rust 实现

首版使用一个 Cargo 工作区。服务入口为 `crafting-table-center --data <目录> serve`，执行端入口为 `crafting-table-worker <配对文件>`。桌面与移动应用、无界面程序共用任务与文件协议。服务端使用 Tokio 和 axum，应用使用 reqwest，执行端使用 ureq。远程中心连接使用 HTTPS。SQLite 和 rusqlite 管理元数据与持久任务队列。首次连接先访问 `GET /api/health`，再使用凭据访问受保护的中心状态。工作区提交 Cargo.lock。[axum](https://docs.rs/axum/latest/axum/) · [rusqlite](https://docs.rs/rusqlite/latest/rusqlite/)

| 部分 | 实现决定 |
|---|---|
| 任务和网络 | 中心创建任务并选执行位置，设备定期通过 HTTPS 领取并回报进度。应用用 `GET /api/state?cursor=…` 读取变更的区段，首次登录、无效游标或旧中心返回完整状态。任务记录区分实际执行端、发起模型请求的进程、模型、计费来源和服务商回执。多个节点共用同一公网 IP 时仍可核对来源。 |
| 资料与工程原件 | SQLite 存项目、版本、权限、内容摘要和上下游引用。资料及产物原件在中心文件系统按摘要存放。项目新对话可以按执行租约查阅本项目普通和归档对话的摘要。聊天归属与归档状态单独保存。执行端按任务授权下载指定版本，以有界缓冲流式收发。上传写临时文件、校验后发布原件，再通过数据库事务登记可见版本。回传按领取凭证幂等提交，确认重跑后通过新任务标识关联原任务。 |
| 中断与恢复 | 领取时发任务租约，设备保存待回传回执。关手机后任务继续。网络恢复后补报，重复回报只提交一次结果。设备进程退出后，按工具的检查点决定是否能续跑。结果未知的付费推理和有副作用的实测进入待确认。 |
| 模型与已有会话 | 模型连接、执行位置、出网路径分别选择。ChatGPT 套餐推理经中枢，工具在所选设备运行。同一设备上打开原工作台对话可复用原目录，既有独立 Codex CLI 会话由原设备管理。任务回执记录模型和计费来源。 |
| 助手后台跟进 | 普通对话完成后，如果出现可能随时间变化且尚未确定的事项，中心在同一对话下排入一次延迟复查。执行端优先处理用户当前的请求。继续聊天或归档会取消旧检查，丢失租约的检查最多恢复一次。只有选择所用连接能核对的公开来源、并确认有值得提醒的新进展时，才回到原对话发消息。 |

日常安装分为客户端和服务端。Windows 与 Android 共用客户端代码，移动适配负责 Android 启动、系统文件选择与本机凭据存储，随 APK 交付。Linux 服务包包含中心和执行端。中心负责数据、同步与任务分派，执行端负责模型调用及工具任务，也可以独立安装到 Windows 或树莓派。

后台复查复用中心的 SQLite 队列、执行租约和同步，默认等待 45 分钟。复查到期后的领取窗口为 12 小时，每个中心 24 小时内最多领取八次。ChatGPT 套餐可在账号和模型允许时请求网页搜索。DeepSeek 使用公开搜索接口，MiniMax 的搜索需要支持 Token Plan 搜索的凭据。执行端核对实际检索结果中的链接及引文，中心在同一事务提交提醒和出处。完成或已经买到的事项、重复结论和无来源的结果保持安静。 [ChatGPT 套餐支持的工具](https://developers.openai.com/siwc/token-sharing-open-source/preview-limitations) · [DeepSeek Search & Fetch](https://api-docs.deepseek.com/guides/search/) · [MiniMax Search](https://github.com/MiniMax-AI/MiniMax-Coding-Plan-MCP)

项目跟进和队列恢复的设计参考了开源实现。 [OpenDot 调度与去重](https://github.com/defog-ai/opendot/blob/687c15b5ca18c0b90853a8b02e33158e3fae5e6b/src/opendot/schedules.py#L208-L285) · [DeepSeek Harness 对话送达](https://github.com/deepseek-ai/deepseek-harness/blob/da0d9842537f4ce472691d53ad9467eaa5a0b0a8/docs/subsystems/schedule.md#L125-L142) · [Pi Durable 的信号与恢复](https://github.com/earendil-works/pi/blob/1174d0a0469da799fae5ebb24bd175bdb35acb37/packages/durable/README.md#signals)

侧栏的「助手」显示最近发回原对话的进展，以及待复查、正在复查和已暂停的事项。点击进展可回到原对话查看。暂停立即停止待执行的检查，也忽略正在运行的检查返回的旧结果。Windows 安装版在客户端运行期间显示系统通知。Android 从同一 HTTPS 中心获取未读标记，后台检查间隔至少 15 分钟，由系统调度。助手页可打开 Android 系统通知设置。[Windows 安装标识](https://learn.microsoft.com/en-us/windows/win32/shell/enable-desktop-toast-with-appusermodelid) · [Android 后台调度](https://developer.android.com/reference/android/app/job/JobInfo.Builder#setPeriodic(long))

「设置 → 设备」展示每台设备在线状态和已报告的能力。PDF 转图及允许迁移的只读 API 对话失败后，可以确认切换到另一台在线执行端。用途依赖原设备或工作目录的任务保留原设备，已有 Codex 会话继续沿用其绑定。回执保存原任务与重跑之间的关系。

项目资料和聊天附件支持读取 DOCX、XLSX 和 PPTX 中可提取的文本。扫描 PDF 可以用中心的 Poppler 和 Tesseract 提取文字。将 `CRAFTING_TABLE_TESSERACT_BIN` 指向 Tesseract 的绝对路径，已有中英文识别包时设置 `CRAFTING_TABLE_OCR_LANG=chi_sim+eng`。原件始终可下载。[Tesseract 命令行](https://tesseract-ocr.github.io/tessdoc/Command-Line-Usage.html)

## 模型连接与 Codex

「设置 → 模型连接」为各服务商保存默认模型和思考强度。对话的「任务选项」可单独选择执行位置、服务商、模型和思考强度。界面按厂商显示模型，并按模型显示可用档位。Codex 的档位由登录后的模型目录返回。回复用一行文字显示中枢或设备、服务商、模型和已应用的档位。[DeepSeek 思考模式](https://api-docs.deepseek.com/guides/thinking_mode/) · [MiniMax OpenAI 兼容接口](https://platform.minimax.io/docs/api-reference/text-openai-api) · [Codex 模型目录](https://learn.chatgpt.com/docs/app-server#models)

只发图片也会按当前模型和执行位置创建聊天请求，原图与回复显示在同一对话。其他只发文件的消息会先保存原件，接着提问时才创建模型请求。用户文字按原样发送，附件和引用资料独立提供给执行端。对话直接展示图片、PDF 预览和文档提取的正文。PDF 转图结果以文件展示，可在单张预览里下载，也可以一次下载含全部原图的 ZIP。

在「设置 → 模型连接」选择服务商并保存密钥。聊天只展示有在线执行端和可选模型的连接。可设置各连接的默认模型，也可把一项连接设为聊天默认。密钥由中心加密保存，执行端凭当前任务的租约取得对应密钥和请求地址。云端及设备进程可用 `CRAFTING_TABLE_OUTBOUND_PROXY` 设置自己的公网代理。PDF 转图使用 Poppler。

OpenAI API、OpenRouter、Google Gemini、通义千问、Kimi、智谱 GLM、xAI Grok 和自定义网关共用现有 Rust Chat Completions 调用与流式转发。模型目录从对应基础地址的 `/models` 读取，没有目录时可以在设置里手填模型 ID。自定义回环地址由中枢同机的执行端调用。服务商预设定义在 [model_providers.rs](../shared/model_providers.rs)。[Pi 模型配置](https://github.com/earendil-works/pi/blob/main/packages/coding-agent/docs/models.md) · [DeepSeek Harness 模型接入](https://github.com/deepseek-ai/deepseek-harness/blob/master/docs/user/guide/providers.zh.md)

Windows 或 Android 在「设置 → 模型连接 → Codex 订阅」为中枢发起授权。系统浏览器回调到本机客户端，客户端通过已验证的中枢连接上交授权回执。中枢用 PKCE 交换令牌、验证签名和套餐授权，将凭据加密保存并集中刷新。执行端持任务租约向中枢请求 Responses API 流，模型 ID 由中枢核定。文件和命令沿用工作台对话目录与执行工具。 [官方 ChatGPT 登录](https://developers.openai.com/siwc/token-sharing-open-source/sign-in) · [套餐模型与推理](https://developers.openai.com/siwc/token-sharing-open-source/models-and-inference)

套餐直连从中枢已有的工作台消息恢复对话，按执行设备复用原对话工作目录。既有安装提供的 Codex App Server 连接可以继续运行在旧授权路径上。该路径使用原设备上的 CLI 会话绑定。

## 构建发布包

从本页对应的分支或发布标签取得源码，中心和客户端使用同一源码版本。以下命令在仓库根目录运行。

### Linux 服务包

Linux 归档以 glibc 2.28 为目标。准备 Rustup、Zig 和 Python 3.11 或更新版本。打包命令在 `dist/` 生成 x86-64 和 ARM64 包，包含中枢、工作台执行端和部署工具。 [Rust 安装](https://rustup.rs/) · [Zig 下载](https://ziglang.org/download/)

```sh
rustup target add x86_64-unknown-linux-gnu aarch64-unknown-linux-gnu
cargo install cargo-zigbuild --locked
cargo zigbuild --locked --release -p crafting-table-center -p crafting-table-worker --target x86_64-unknown-linux-gnu.2.28 --target aarch64-unknown-linux-gnu.2.28
python3 packaging/linux/build-archives.py --target-dir target
```

### Windows 安装程序

在 Windows x64 安装 Rustup、Visual Studio C++ 生成工具、Node.js 20 或更新版本和 Inno Setup。执行端构建使用 Windows 自带的 .NET Framework 编译器。让 `ISCC.exe` 在 PowerShell 的 `PATH` 中可用，安装程序写入 `dist/`。[Inno Setup 下载](https://jrsoftware.org/inno-setup/downloads) · [安装规则](../packaging/windows/crafting-table.iss)

```powershell
npm.cmd ci --ignore-scripts --prefix packaging/windows/browser
cargo build --release --locked -p crafting-table-app -p crafting-table-center -p crafting-table-worker
$buildDir = (Resolve-Path .\target\release).Path
ISCC.exe "/DBuildDir=$buildDir" .\packaging\windows\crafting-table.iss
```

正式安装包可在 `$buildDir/windows-tools` 放入同版本的官方 `node.exe` 和 `Node-LICENSE.txt`。安装后的后台浏览器优先使用随包运行时及已锁定的 Playwright，Windows 提供 Edge。已有的执行端配置也允许使用已安装的 Node.js。 [Node.js 官方下载](https://nodejs.org/en/download)

配置独立桌面应用时，在 Windows 执行端本机登记能够直接创建 Win32 窗口的可信程序。登记名是对话内工具可选择的名称。路径、固定参数和凭据各自由执行端本机管理。同名重新登记可替换配置，撤销将在下一轮生效。

```powershell
crafting-table-worker.exe desktop-app-add <配对文件> <名称> <应用exe绝对路径> [固定参数...]
crafting-table-worker.exe desktop-app-list <配对文件>
crafting-table-worker.exe desktop-app-remove <配对文件> <名称>
```

### Android 安装包

准备 JDK、Android SDK 和 NDK，用自己的签名密钥构建 ARM64 APK。[Android 构建与签名](../android/README.md#在-windows-重建)

## 开发与复验

安装 Python 3 和 Poppler 后，可用发布构建运行原生端到端测试。完整的检查命令见开发约定和验证记录。[开发约定](../AGENTS.md) · [验证记录](verification.md)

```sh
cargo build --workspace --release --locked
python tests/native_e2e.py
```

### 正式使用与验收环境

日常开发用发布构建开启验收模式。正式客户端和中枢仍按正常安装和连接流程使用。两套可在同一台机器运行，各有自己的安装或启动入口、凭据和数据。

| 组件 | 正式使用 | 开发与验收 |
|---|---|---|
| Windows 客户端 | 从安装程序的入口打开，用户数据位于 `%LOCALAPPDATA%\Crafting Table` | 从单独的构建目录运行 `crafting-table.exe --qa`，用户数据位于 `%LOCALAPPDATA%\Crafting Table QA`，界面显示「验收环境」 |
| Android 客户端 | 「工作台」，应用 ID 为 `dev.craftingtable.desk` | 「工作台验收」，应用 ID 为 `dev.craftingtable.desk.qa`。两份应用各自保存连接、草稿和缓存，可分别安装、卸载。[验收 APK](../android/README.md#在-android-10-模拟器验收) |
| 中枢与执行端 | 使用各端正式安装的服务、数据目录和配对文件 | 使用空的独立目录、单独端口和新生成的验收配对。执行端以此配对文件启动，对话目录和回执随该文件存放 |

从仓库运行 `python tests/qa_session.py` 会启动监听回环地址的临时中枢和执行端，打印独立连接码，并提供模拟模型回复。Windows 从构建目录加 `--qa` 打开客户端，粘贴该连接码。安卓模拟器用 ADB 将连接码所示回环端口转发到运行脚本的机器，再在「工作台验收」中填码。脚本退出会停止临时服务并清理本次数据。加 `--check` 可复跑同机并行、凭据错配和清理用例。

手动创建验收中枢时，在 `serve`、`pair` 或 `revoke` 子命令前加 `--data <验收目录> --qa`。中枢会把该目录标为验收环境。客户端在鉴权前检查中枢类型。验收配对的执行端会使用验收中枢，并关闭本机正式 Codex 登录探测。

Windows 安装器中自带的「启动本机测试中心」是供普通客户端连接的本机试用服务。开发使用上面的临时验收入口。验收结束后，可关闭验收客户端，按需清理其独立 Windows 数据目录或卸载安卓「工作台验收」。正式安装和卸载仍通过系统入口。

## 验收设备与历史兼容

以下设备用于实机验收。

| 设备 | 可核对信息 | 开发用途 |
|---|---|---|
| Windows 笔记本 | 本机检测为 Windows 11 专业版，Intel Core Ultra 7 255H、32 GiB 物理内存、GeForce RTX 5050 Laptop GPU。 | 桌面客户端、Windows 专用软件、原生构建与联调。 |
| 华为手机 | USB 真机为 ALP-AL00、Android 10 / API 29、arm64-v8a、麒麟 970。 | APK 安装、中文输入、系统文件选择、Wi‑Fi 与移动数据。 |
| 树莓派 4B | 板上只读核对为 Model B Rev 1.5、8 GB 规格，Debian 13 (trixie)、arm64、glibc 2.41；已有 pdfinfo 和 pdftoppm。 | 无界面执行端、ARM 软件和硬件实测。 |
| 阿里云 | 用户指定的唯一云中心。实际镜像、CPU 架构、配额与可用空间以该实例为准。 | 中心服务、持久存储、云端模型或工具任务。 |

Nexus 保留为设备协议、旧记录、适配器与发布回归的参考。1.1.8 发布资料记录了 Windows 和树莓派的任务回传、文件摘要、重连和安卓交互。其设备清单来自 `GET /api/state` 的 `nodes`。验收时使用新执行端的 `nexus-devices` 只读接口核实，当时的 Nexus 1.1.8 实例正在运行，能看到在线的 Windows x86_64 和 Linux aarch64 两台设备。工作台使用自己的项目数据和配对身份。旧节点要执行工作台任务时，单独配对新执行端。[Nexus 发布记录](https://github.com/Ann5t/crafting-table/releases/tag/v1.1.8)
