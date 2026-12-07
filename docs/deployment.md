# 工作台（Crafting Table）个人部署

## 0.2.3 模型选择与对话整理

阿里云中心、树莓派和 Windows 已升级。升级前备份并校验了中心数据，升级后核对原项目、任务、登录和设备配对。使用中心已配置的 MiniMax 连接取回了供应商实时型号列表。验收时 DeepSeek 连接尚未保存中心密钥，其列表显示官方候选。

在华为手机打开 Codex 并发送测试消息，公网中心自动选择已登录 ChatGPT 的 Windows 执行端。回执记录实际模型 `gpt-6.2-sol` 和 ChatGPT 订阅计费。另一客户端通过同一中心续问，Windows 接续同一个官方会话，手机收到了回复。[验收记录](verification.md#codex-订阅授权)

## 0.2.2 公网 HTTPS 切换

阿里云成都 ECS 已启用 Let's Encrypt 签发的公网 IP 证书，Caddy 通过 TCP 443 自动续期。公网健康检查和管理凭据通过校验，原项目和任务可读。中心、同机执行端和公网反代均使用 `crafting-table` 服务名。数据迁入 `/var/lib/crafting-table`，沿用原管理凭据、设备配对和备份链。旧工作台服务及其私网 DNS 适配已停用。[公网部署](network-setup.md)

Windows 安装到 `%LOCALAPPDATA%\Programs\Crafting Table`，沿用 DPAPI 管理凭据和 `windows` 设备配对。树莓派以原身份 `rpi4b` 上线，执行端、配对配置和监督日志迁到各自的 `crafting-table` 目录。两台设备均经公网 HTTPS 上报心跳。

华为 ALP-AL00 的 Android 10 真机安装了正式签名的 `dev.craftingtable.desk`。首次打开时中心地址为空，填入公网地址和管理凭据后可读原有项目和对话。应用强制停止后再次启动会自动连接，运行中切换 Wi-Fi 和移动数据也能继续同步。旧 Android 应用仍保存原来的本机草稿。[Android 升级说明](../android/README.md)

## 0.2.1 升级记录

阿里云保存本人设备共用的项目、资料、对话和任务。2026 年 12 月 7 日，阿里云 x64 中心和云端执行端、Debian 13 ARM64 的树莓派执行端已从 0.2.0 升到 0.2.1。云端两项 systemd 服务继续自动启动。树莓派沿用原配对身份和定时监护，新进程已回报心跳。原有 HTTPS 入口、配对和 Nexus 进程在那次升级中保持连续。

升级前在独立目录从云中心备份中还原数据库与原件，核对旧项目和两页 PDF 的 ZIP。升级后再经正式私网 HTTPS 下载旧 ZIP，SHA-256 仍为 `82f6d496bc435b0ab881dff3f1e55acdc2153116a6713338e1fde97f7742fd17`。服务器可用随包安装的备份工具生成与校验备份。[备份说明](../packaging/linux/INSTALL.md)

Windows 已从 0.1.2 覆盖升级到 0.2.1，沿用原登录和开始菜单入口，原项目可打开，客户端保存的旧 ZIP 与上述摘要一致。Android 10 模拟器已从 0.2.0 覆盖升级，保存的登录、旧项目、附件和旧任务均可读取。

12 月 7 日，华为 ALP-AL00 真机已从 0.1.2 覆盖升级到 0.2.1。沿用原登录，在「四端实机验收」的原对话中添加两页 PDF，选择 `rpi4b` 并发送。阿里云仅登记了一项新任务，树莓派生成两张 PNG。Windows 工作台收到新回执，从该回执保存的 ZIP 与云端原件、上次实机验收的 ZIP 逐字节相同。[覆盖升级验收](verification.md#021-覆盖升级验收)

## 0.1.2 四端覆盖安装记录

四端均已运行过 0.1.2。以下为当时的设备与安装记录。

| 位置 | 本次安装 | 管理入口 |
|---|---|---|
| 阿里云 ECS | Ubuntu 26.04.1 LTS，x86-64。中心与云端执行端均运行 0.1.2，两个 systemd 服务已启用开机启动。 | 中心本机监听 `127.0.0.1:8765`。 |
| Windows | 0.1.2 已安装到当前用户。中文桌面和开始菜单均显示「工作台」，「关于」列出两个正式名与版本。 | 客户端沿用当前 Windows 用户的 DPAPI 凭据。从桌面入口可直接打开原项目。 |
| 华为 ALP-AL00 | Android 10，ARM64。已使用原签名覆盖安装 0.1.2，中文界面显示「工作台」。 | 手机沿用原登录和中心地址，「四端实机验收」中可回看转换结果。 |
| 树莓派 4B | Debian 13 ARM64。0.1.2 执行端以原身份 `rpi4b` 上线并报告 `pdf` 能力，板上使用 `pdfinfo` 和 `pdftoppm`。 | 执行端位于 `~/.local/lib/antou`。`pi` 的 crontab 每分钟检查一次，进程锁确保只运行一个实例。 |

本次覆盖升级后，手机和电脑均能打开「四端实机验收」的原任务。电脑显示「已生成 2 张 PNG」。从云端取回的 ZIP 与更名前在电脑保存的文件 SHA-256 相同。阿里云上的原 Nexus 进程在升级期间持续运行。[两页测试样本](../tests/two-pages.pdf)

## 常规检查

在云机运行以下命令检查中心和同机执行端。

~~~sh
systemctl status crafting-table-center crafting-table-worker crafting-table-public-https --no-pager
curl --noproxy '*' -fsS http://127.0.0.1:8765/api/health
~~~

中心的持久数据在 `/var/lib/crafting-table`。管理凭据保存在云机的 `owner.key` 和已登录的个人客户端。树莓派使用自己的设备配对凭据，执行端日志位于 `~/.local/state/crafting-table/worker.log`。

迁移到公网时，先验证新入口，再更新各客户端的连接地址及远程执行端配对文件的 `server` 字段，最后核对登录、心跳和结果下载。[公网部署](network-setup.md)

## 正式 0.2.1 的模型与 Windows 执行端

默认 MiniMax 连接使用 MiniMax-M4，密钥由中心加密保存并授权给云端执行端。华为真机从中心收到真实回复。Windows 以 `windows` 身份登记，当前用户登录后由「Crafting Table Windows Worker」计划任务启动。手机把热仿真交给这台电脑后，原对话收到了 MATLAB R2026a 的结果。Windows 客户端保存的产物与中心摘要一致。[实测记录](verification.md#对话分派与-dot-验收)

随后通过正式中心接口在同一段对话提交 `thermal-test`，指定 `rpi4b` 读取这份 Windows 仿真原件的第 1 版。树莓派每秒读取一次板载温度，共得到 40.407、40.407、39.920、38.946 °C。结果中记录的输入 SHA-256 与电脑保存的仿真 JSON 一致。由原件版本也能查到这次板上任务及其结果。此时云端、Windows 和树莓派三个执行端均在线。

## 更名前的四端实机验收

Windows 与树莓派从当时的 HTTPS 入口读到了实际案头健康响应。华为手机在原生应用内登录并打开「四端实机验收」。中心已收到 `rpi4b` 的心跳，能力为 `pdf`。Windows 原生应用的项目任务页也显示 `rpi4b · 在线`。

12 月 6 日 23:56（北京时间），本人在华为手机上提交了两页 PDF。树莓派 `rpi4b` 完成转换，Windows 案头的同一项目显示「已生成 2 张 PNG」。通过 Windows 客户端的「保存 ZIP」下载后，SHA-256 与云端回执一致。单页文件与压缩包中的图片逐字节相同。[两页测试样本](../tests/two-pages.pdf)

12 月 7 日复核，Linux 安装包由 r2 升至 r3 并再次安装后，仍可经当时的 HTTPS 入口查询中心、两个在线设备和已有任务。
