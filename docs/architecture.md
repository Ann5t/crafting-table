# 工作台产品与架构

工作台的详细需求见[短 PRD](工作台-产品定义-v0.7.docx)。安装从[仓库首页](../README.md)开始，开发检查和实测按[开发约定](../AGENTS.md)与[验证记录](verification.md)执行。

## 产品与交互

本人从手机或电脑的工作台应用交办工作，换设备仍能接着做，并查清每个结论用了什么资料、在哪台设备上产出。阿里云集中保存对话、项目资料、任务和成果记录。Windows、树莓派及其他获授权设备可按任务补充专用软件、实测环境、CPU、GPU 与存储容量。Tailscale 提供私网通路，各设备继续按自己的 Clash 规则上网。

| 使用目的 | 产品行为 |
|---|---|
| 随手办事 | 在普通对话里提问或添加附件，写明希望模型或工具完成的工作。耗时任务提交后可以关闭应用，从原对话取回结果。 |
| 推进项目 | 同一项目有多段对话和一份共享资料池。本人可增删、改名，AI 按授权读取、引用或整理。保留版本、来源、运行记录与产物去向。普通对话可归到已有项目。 |
| 跨设备执行 | 云端能做的就地处理。专用任务分派到 Windows 的已有工作会话或板上实际环境。执行设备可直接请求获授权模型，断线后补报。 |
| 掌握模型和费用 | 中心管理默认连接，单次可指定模型和执行位置。分别记录请求发起设备、所用模型与计费来源。DeepSeek、MiniMax 接 API，Pro 100 通过设备上已登录的 Codex 接续原会话，目标型号为 GPT‑6.2 Sol。 |
| 回顾与主动发现 | 归档、跨项目检索、时间线可找回原始问题和依据。Dot 围绕未决问题推送有出处且有新意的线索，重复内容保持安静，未回复也能归档找回。 |

浅暖白底、深灰中文正文、舒适字号与留白，接近 Codex 的阅读习惯。普通正文用比例字体，等宽字体留给代码。桌面左侧是项目和最近对话，正文与底部输入框对齐，执行设备在「任务选项」中选择。桌面可在对话旁查看依据与产物。手机用单列，默认正文 17 逻辑像素并跟随系统字号，输入区和附件动作靠近底部。上传、断网、失败与完成有明确反馈，新增结果保留正在阅读的位置。切换项目或重开应用时，可继续编辑本机保存的文字草稿。常用按钮直接描述动作，任务选项有单次变更时会显示提示。[0.1.2 桌面参考图](screenshots/工作台-Windows.png) · [0.1.2 手机参考图](screenshots/工作台-360px.png)

## 已交付的实现

| 部件 | 职责 |
|---|---|
| 中心 | `antou-center` 通过 axum 提供 API，SQLite 保存项目、会话、设备、租约和归档状态，文件按 SHA-256 存放。记录资料版本、任务前因后果、归档来源和结果的后续用途。模型密钥加密保存，登记设备按任务取用。 |
| 执行端 | `antou-worker` 主动向中心领取本机任务，空闲时每 2 秒查询一次，执行中每 6 秒续约。先把回执写入本机，再送到中心。支持 Poppler、DeepSeek、MiniMax、Codex 原会话、MATLAB CPU 仿真与 GPU FFT、ARM 温度实测和存储接力。通过 `nexus-devices` 可只读查看 Nexus 1.1.8 设备。 |
| 原生界面 | Slint 负责桌面和移动布局，Windows 使用原生文件对话框与 DPAPI，Android 使用系统文档选择器和 Keystore。客户端在系统保护下保存连接凭据，应用带上状态游标来读取有变更的区段。桌面在对话旁展示证据，手机使用单列布局并跟随系统字号。 |
| 项目线索 | 中心围绕关注词和对话中的未决问题，在资料、任务结果及获准的 RSS／Atom 订阅里复查。新证据带出处与下一步，匹配同一内容时合并，可归档与恢复。 |

资料原件最多 256 MiB，可由应用或设备分块上传、流式下载。对话附件、正文提取和专用科研工具的结构化输入上限为 12 MiB。每个 PDF 最多 100 页，转换输出上限 40 MiB。自 0.2.1 起，客户端统一用对话附件提交原件。中心将明确的逐页转图指令匹配到本机工具，并保留旧版专用任务格式以继续查看、派发和重跑历史任务。

## 部署分工

| 位置 | 工作台承担的工作 |
|---|---|
| 阿里云服务器 | 运行唯一的中心，通过私网 HTTPS API 为各应用提供数据。保存项目、对话、资料版本和任务记录。云端问答、资料检索和工具任务直接在这里执行。 |
| Windows 电脑 | 安装工作台桌面软件，从开始菜单或桌面图标打开独立窗口。需要运行专用软件时启用本机执行端，记录已有会话、工作目录、输入版本和结果。 |
| 树莓派 4B | Rust 执行端负责 ARM 平台的实测，默认同时运行一项设备任务。发布前确认操作系统用户空间架构、内存和可用接口，再选 arm64 或 armhf 构建。 |
| 手机 | 安装签名 APK，点工作台图标进入项目、对话和资料。使用系统文件选择器上传原件、保存成果。在 Android 真机上分别用 Wi‑Fi 和移动数据验收，USB 只用于开发调试。 |

中心地址可配置，默认各设备已经在同一私网。使用 Tailscale 时，中心可通过私网 HTTPS 名称提供服务。应用另外验证管理会话和可撤销的设备凭据，每台执行端只领取自己的任务与获准的项目文件。[Tailscale 私网服务说明](https://tailscale.com/docs/reference/tailscale-cli/serve)

## 部署入口

Tailscale 和 Clash／Mihomo 在工作台之外配置和更新。账号、订阅、VPN 权限、系统路由和 DNS 由网络工具管理。工作台的安装包可以离线安装。实际接入时，应用和执行端需要能够访问中心的私网 HTTPS 地址。已有具备可信 HTTPS 入口的局域网也可使用。

推荐顺序为阿里云入网并准备私网 HTTPS，其他设备先验证私网和日常 Clash 分流，然后安装对应的工作台软件。在客户端首次启动页填写中心完整地址、测试连接、登录。在需要承担任务的设备上另行配对执行端。工作台内的设置分开显示中心连接、本人登录或设备配对、执行节点的外网连通性。外部探测由选定的执行节点发起，服务端点和代理地址可配置。

## 客户端与发布包

Rust + Slint 直接绘制应用窗口。Windows 和 Android 共用对话、资料、任务状态和私网 API 客户端。手机采用单列，桌面并排显示项目导航与工作区。中心与执行端使用独立的 Cargo 包。[Slint 平台说明](https://slint.dev/faqs) · [Slint Android 构建文档](https://docs.slint.dev/latest/docs/slint/guide/platforms/mobile/android/)

| 发布对象 | 构建和运行方式 | 首次启动与平台差异 |
|---|---|---|
| Windows x64 | `x86_64-pc-windows-msvc`，交付用户级安装包（.exe），附可选本机执行端。 | 登录后可启用执行端。需要操作桌面软件的任务在当前交互用户会话运行，锁屏和注销分别实测。桌面应用使用系统文件对话框。 |
| Android 10、arm64 | `aarch64-linux-android`，交付签名 APK。开发机使用 SDK、NDK 和签名工具，用户安装已构建的包。 | 应用声明 `android.permission.INTERNET`，用系统文档选择器读写授权文件。退出应用后由中心继续已提交任务，重开按游标补读。升级沿用应用标识和签名。 |
| 阿里云 Linux | 按实际用户空间选 `x86_64-unknown-linux-gnu` 或 `aarch64-unknown-linux-gnu`，发布对应归档与 systemd 服务。 | 中心监听本机 `127.0.0.1:8765`。可用 Tailscale Serve 把该地址提供为私网 HTTPS 的 443 端口。 |
| 树莓派 4B | Raspberry Pi OS 的 `arm64` 用 `aarch64-unknown-linux-gnu`，32 位 `armhf` 用 `armv7-unknown-linux-gnueabihf`。无界面执行端作为 systemd 服务。 | 安装与用户空间架构及 libc 兼容的包。服务使用独立设备凭据、任务目录和所需的硬件权限。 |

Windows 与 Android 的平台适配层负责文件选择和凭据保护。Windows 可用当前用户的 DPAPI，Android 用 Keystore 中的密钥加密应用私有目录里的凭据。首个可安装样包先验中文输入法、文件选取、系统字体缩放和后台返回。macOS、iOS 的安装包待有对应签名与真机环境后另验。[Windows DPAPI](https://learn.microsoft.com/en-us/windows/win32/api/dpapi/nf-dpapi-cryptprotectdata) · [Android Keystore](https://developer.android.com/privacy-and-security/keystore) · [Android 系统文件选择器](https://developer.android.com/training/data-storage/shared/documents-files) · [Windows 交互式服务限制](https://learn.microsoft.com/en-us/windows/win32/services/interactive-services)

构建 Windows 包使用 MSVC 和 Windows SDK，随包提供选定渲染器及应用确需的运行库。构建 Android 包时为 Rust 添加 `aarch64-linux-android` 目标，准备 JDK、Android SDK Platform、Build Tools、NDK 和 ADB，按 Slint 的 Android 流程生成并签名 release APK。清单的最低 API 需覆盖手边的 Android 10（API 29）。Linux 归档在兼容目标系统的环境构建，再到云机和板上用实际服务账号运行。记录每个产物的目标、版本和校验值。[Slint Android 打包](https://docs.slint.dev/latest/docs/slint/guide/platforms/mobile/android/) · [Rust 目标平台](https://doc.rust-lang.org/rustc/platform-support.html)

## 私网与公网分开配置

各设备通过私网访问同一个工作台中心，访问公网的方式按设备选择。设备平时常开 Clash 时，优先复用本机已有的分流规则和订阅。如果希望多台设备共用出口，可把 Clash／Mihomo 网关放在阿里云或另一台常开设备上，部署前核验上游连通性、带宽和流量费用。

| 模式 | 实际路径和适用范围 |
|---|---|
| 私网工作流 | 手机或执行端 → 私网 HTTPS → 工作台中心。调度、进度、项目文件和结果都走此路径。应用的内部 HTTP 客户端显式禁用环境代理，目标限于配置的私网中心。 |
| **各设备使用本机 Clash** | 云端检索用阿里云的出口，Windows 或树莓派直接请求模型时用各自的出口。手机负责交办任务。公网请求沿用执行设备已生效的 TUN 分流，或由工作台进程显式连接本机 Clash 的 HTTP／SOCKS 端口。各设备可选不同节点。 |
| **仅工作台共用一个代理（可选）** | 云端检索进程使用本机网关，Windows 或树莓派的工作台进程通过私网连接同一网关。外部检索和模型连接可分别选择出口，其他应用沿用设备原有设置。 |
| **指定设备整机使用订阅出口（可选）** | 该设备选用 Tailscale 出口节点 → 网关接收转发的公网流量 → 网关透明转发给 Mihomo → 上游节点。网关需同时处理本机产生和其他设备转发的公网请求，并为私网及上游隧道本身保留正确路由。该设备其他应用的公网访问也受此次选择影响。网关将某站点设为直连时，该站点看到的是网关自身的公网出口。 |

Windows 和 Linux 使用独立 Tailscale 客户端时，为工作台中心保留 Tailscale 路由和私网域名解析。若 Clash 开启 TUN，还需核对路由排除和 DNS 分流。手机与电脑应用连接同一个中心地址。[Tailscale 与其他 VPN 共存](https://tailscale.com/docs/reference/faq/other-vpns) · [Mihomo TUN 路由](https://wiki.metacubex.one/en/config/inbound/tun/)

Android 同一用户只能启用一个系统 VPN。手机需要常开 Clash 时，可选用支持 Tailscale 出站和自定义规则的 Mihomo 客户端，授权它加入自己的 Tailscale 私网。由这一个客户端把工作台中心的私网域名和地址经 Tailscale 转发，公网继续套用原有订阅规则。此模式无需选择出口节点。上游内核自 v1.19.25 加入该功能，当前手机的具体客户端与移动网络表现待实测。[Android VPN](https://developer.android.com/develop/connectivity/vpn) · [Mihomo Tailscale 出站](https://wiki.metacubex.one/config/proxies/tailscale/) · [Mihomo v1.19.25](https://github.com/MetaCubeX/mihomo/releases/tag/v1.19.25)

工作台显式选用代理时通过 HTTP CONNECT 或 SOCKS5 连接，失败向任务报告。同机代理使用回环地址，跨机共用的代理监听在私网地址并限制允许的设备。工作台仅保存代理地址和凭据引用，订阅与节点密钥由各自的 Clash 客户端管理。设备与中心通信使用独立 HTTP 客户端，并由实际网络路由进入私网。[Mihomo 代理端口](https://wiki.metacubex.one/en/config/inbound/port/) · [reqwest 代理设置](https://docs.rs/reqwest/latest/reqwest/struct.ClientBuilder.html#method.no_proxy)

整机共用出口时，先由网关发布 Tailscale 出口，经管理员批准，再由各客户端选用。网关需让客户端转发来的公网流量进入 Mihomo 并命中上游规则。对要求经订阅的流量，上游不可用时按失败处理。实际核验 IPv4、可用的 IPv6、DNS 及所需 UDP，并记录上游支持范围。手机也可只运行独立 Tailscale 客户端，由网关运行 Mihomo。按设备决定是否允许访问本地 Wi‑Fi 上的打印机、投屏设备或 NAS。[Tailscale 出口节点](https://tailscale.com/docs/features/exit-nodes) · [客户端与本地网络访问](https://tailscale.com/docs/features/exit-nodes/use) · [Mihomo TUN](https://wiki.metacubex.one/en/config/inbound/tun/)

## Rust 实现

首版使用一个 Cargo 工作区。服务入口为 `antou-center --data <目录> serve`，执行端入口为 `antou-worker <配对文件>`。桌面与移动应用、无界面程序共用任务与文件协议。服务端使用 Tokio 和 axum，应用使用 reqwest，执行端使用 ureq。远程中心连接使用 HTTPS。SQLite 和 rusqlite 管理元数据与持久任务队列。首次连接先访问 `GET /api/v1/health`，再使用凭据访问受保护的中心状态。工作区提交 Cargo.lock。[axum](https://docs.rs/axum/latest/axum/) · [rusqlite](https://docs.rs/rusqlite/latest/rusqlite/)

| 部分 | 实现决定 |
|---|---|
| 任务和网络 | 中心创建任务并选执行位置，设备定期通过 HTTPS 领取并回报进度。应用用 `GET /api/state?cursor=…` 读取变更的区段，首次登录、无效游标或旧中心返回完整状态。任务记录区分实际执行端、发起模型请求的进程、模型、计费来源和服务商回执。多个节点共用同一公网 IP 时仍可核对来源。 |
| 资料与工程原件 | SQLite 存项目、版本、权限、内容摘要和上下游引用。资料及产物原件在中心文件系统按摘要存放。执行端按任务授权下载指定版本，以有界缓冲流式收发。上传写临时文件、校验后发布原件，再通过数据库事务登记可见版本。回传按领取凭证幂等提交，确认重跑后通过新任务标识关联原任务。 |
| 中断与恢复 | 领取时发任务租约，设备保存待回传回执。关手机后任务继续。网络恢复后补报，重复回报只提交一次结果。设备进程退出后，按工具的检查点决定是否能续跑。结果未知的付费推理和有副作用的实测进入待确认。 |
| 模型与已有会话 | 模型连接、执行位置、出网路径分别选择。云端和获准的设备均可直接请求所选模型，凭据依连接和节点授权。Codex 由所在设备预先绑定会话编号和工作目录，记录实际工作目录及完整 Git 提交标识，恢复后核对新增结果仍归原会话。Pro 100 单独验证账号、目标部署与实际计费，额度异常保留停点。[Codex 会话接口](https://learn.chatgpt.com/docs/app-server) |
| 外部检索与 Dot | 中心定期从获准的 RSS／Atom 来源获取条目，记录 URL、时间及原文位置。Dot 筛选与未决问题相关的新材料和结果，合并重复项，给出原文及关联理由。 |

中心和执行端分别构建与部署。Windows 与 Android 共用客户端代码，Android 系统接口位于移动平台适配 crate。各 crate 内按现有职责组织模块，例如中心的 HTTP 接口、任务和数据存储。

## 模型连接与 Codex

在「设置 → 模型连接」填写 DeepSeek 或 MiniMax 的密钥、设定默认模型，并为已登记的执行端授权。中心加密保存凭据，执行端凭当前任务取用。对话的「任务选项」可为一次请求指定模型和执行位置。云端及设备进程可用 `ANTOU_OUTBOUND_PROXY` 设置自己的公网代理。PDF 转图直接使用 Poppler。

接续已有 Codex 会话时，先在原设备登录 ChatGPT，配置 `ANTOU_CODEX_WORKSPACE`，用 `antou-worker codex-bind <工作目录> <会话编号>` 登记该会话。随后在工作台的「任务选项」填写会话编号。结果保存实际模型、工作目录和 Git 提交摘要。

## 构建发布包

从仓库根目录执行构建命令。Windows 安装规则位于 [packaging/windows](../packaging/windows)，Android 构建与签名见[手机构建说明](../android/README.md)。

Linux 归档以 glibc 2.28 为目标。开发环境准备好两种 Rust Linux 目标、Zig 和 cargo-zigbuild 后，从本目录运行以下命令即可重建。打包脚本使用 Python 3.11 或更高版本。

```sh
cargo zigbuild --locked --release -p antou-center -p antou-worker --target x86_64-unknown-linux-gnu.2.28 --target aarch64-unknown-linux-gnu.2.28
python packaging/linux/build-archives.py --target-dir target
```

## 验收设备与历史兼容

以下设备用于实机验收。

| 设备 | 可核对信息 | 开发用途 |
|---|---|---|
| Windows 笔记本 | 本机检测为 Windows 11 专业版，Intel Core Ultra 7 255H、32 GiB 物理内存、GeForce RTX 5050 Laptop GPU。 | 桌面客户端、Windows 专用软件、原生构建与联调。 |
| 华为手机 | USB 真机为 ALP-AL00、Android 10 / API 29、arm64-v8a、麒麟 970。 | APK 安装、中文输入、系统文件选择、Wi‑Fi 与移动数据。 |
| 树莓派 4B | 板上只读核对为 Model B Rev 1.5、8 GB 规格，Debian 13 (trixie)、arm64、glibc 2.41；已有 pdfinfo 和 pdftoppm。 | 无界面执行端、ARM 软件和硬件实测。 |
| 阿里云 | 用户指定的唯一云中心。实际镜像、CPU 架构、配额与可用空间以该实例为准。 | 中心服务、持久存储、云端模型或工具任务。 |

Nexus 保留为设备协议、旧记录、适配器与发布回归的参考。1.1.8 发布资料记录了 Windows 和树莓派的任务回传、文件摘要、重连和安卓交互。其设备清单来自 `GET /api/state` 的 `nodes`。验收时使用新执行端的 `nexus-devices` 只读接口核实，当时的 Nexus 1.1.8 实例正在运行，能看到在线的 Windows x86_64 和 Linux aarch64 两台设备。工作台使用自己的项目数据和配对身份。旧节点要执行工作台任务时，单独配对新执行端。[Nexus 发布记录](https://github.com/Ann5t/crafting-table/releases/tag/v1.1.8)
