# 工作台（Crafting Table）个人部署

阿里云保存本人设备共用的项目、资料、对话和任务。2026 年 12 月 7 日，阿里云 x64 中心和云端执行端、Debian 13 ARM64 的树莓派执行端已从 0.2.0 升到 0.2.1。云端两项 systemd 服务继续自动启动。树莓派沿用原配对身份和定时监护，新进程已回报心跳。原 Tailscale HTTPS、配对和 Nexus 进程保持连续。

升级前在独立目录从云中心备份中还原数据库与原件，核对旧项目和两页 PDF 的 ZIP。升级后再经正式私网 HTTPS 下载旧 ZIP，SHA-256 仍为 `82f6d496bc435b0ab881dff3f1e55acdc2153116a6713338e1fde97f7742fd17`。服务器可用随包安装的备份工具生成与校验备份。[备份说明](packaging/linux/INSTALL.md)

Windows 已从 0.1.2 覆盖升级到 0.2.1，沿用原登录和开始菜单入口，原项目可打开，客户端保存的旧 ZIP 与上述摘要一致。Android 10 模拟器已从 0.2.0 覆盖升级，保存的登录、旧项目、附件和旧任务均可读取。华为真机的安装界面要求机主输入锁屏密码，安装和实机复验待完成。[覆盖升级验收](TEST-PLAN.md#021-覆盖升级验收)

## 0.1.2 四端覆盖安装记录

四端均已运行过 0.1.2。以下为当时的设备与安装记录。

| 位置 | 本次安装 | 管理入口 |
|---|---|---|
| 阿里云 ECS | Ubuntu 26.04.1 LTS，x86-64。中心与云端执行端均运行 0.1.2，两个 systemd 服务已启用开机启动。 | 私网入口见云机的 `tailscale serve status`，中心本机监听 `127.0.0.1:8765`。 |
| Windows | 0.1.2 已安装到当前用户。中文桌面和开始菜单均显示「工作台」，「关于」列出两个正式名与版本。 | 客户端沿用当前 Windows 用户的 DPAPI 凭据。从桌面入口可直接打开原项目。 |
| 华为 ALP-AL00 | Android 10，ARM64。已使用原签名覆盖安装 0.1.2，中文界面显示「工作台」。 | 手机沿用原登录和 Tailscale 私网地址，「四端实机验收」中可回看转换结果。 |
| 树莓派 4B | Debian 13 ARM64。0.1.2 执行端以原身份 `rpi4b` 上线并报告 `pdf` 能力，板上使用 `pdfinfo` 和 `pdftoppm`。 | 执行端位于 `~/.local/lib/antou`。`pi` 的 crontab 每分钟检查一次，进程锁确保只运行一个实例。 |

本次覆盖升级后，手机和电脑均能打开「四端实机验收」的原任务。电脑显示「已生成 2 张 PNG」。从云端取回的 ZIP 与更名前在电脑保存的文件 SHA-256 相同。阿里云上的原 Nexus 进程在升级期间持续运行。[两页测试样本](tests/two-pages.pdf)

## 常规检查

在云机运行以下命令查看中心、执行端和私网入口。

~~~sh
systemctl status antou-center antou-worker --no-pager
tailscale serve status
curl --noproxy '*' -fsS http://127.0.0.1:8765/api/v1/health
~~~

中心的持久数据在 /var/lib/antou。管理凭据留在云机的 owner.key 和已登录的个人客户端。树莓派只保存自己的设备配对凭据，执行端日志位于 ~/.local/state/antou/worker.log。

## 正式 0.2.1 的模型与 Windows 执行端

默认 MiniMax 连接使用 MiniMax-M4，密钥由中心加密保存并授权给云端执行端。华为真机从中心收到真实回复。Windows 以 `windows` 身份登记，当前用户登录后由「Crafting Table Windows Worker」计划任务启动。手机把热仿真交给这台电脑后，原对话收到了 MATLAB R2026a 的结果。Windows 客户端保存的产物与中心摘要一致。[实测记录](TEST-PLAN.md#对话分派与-dot-验收)

## 更名前的四端实机验收

已在本人的 Tailscale 管理页启用 HTTPS 证书，云机已取得证书域名。`tailscale serve status` 显示私网入口转发到案头中心。首次签发证书时，阿里云 ECS 的两台内网 DNS 地址与 Tailscale 的入站过滤网段重叠。云机网卡实际收到查询回复，系统解析器却超时。新版服务包在安装时检查此条件。[服务端安装与重装](packaging/linux/INSTALL.md)

已在这台 ECS 上通过正式安装包修复，随后重复安装。两台 DNS 均通过 UDP 和 TCP 复测。第二次安装自动跳过修复，原 Nexus、案头中心和云端执行端的进程号均一致，管理凭据及两份设备凭据均保持一致。修复服务 `antou-aliyun-dns.service` 已设置为随 Tailscale 启动。这次没有重启云机。

云机已收到证书。Windows 与树莓派从同一私网 HTTPS 地址读到了实际案头健康响应。华为手机在原生应用内登录并打开「四端实机验收」。中心已收到 `rpi4b` 的心跳，能力为 `pdf`。Windows 原生应用的项目任务页也显示 `rpi4b · 在线`。

12 月 6 日 23:56（北京时间），本人在华为手机上提交了两页 PDF。树莓派 `rpi4b` 完成转换，Windows 案头的同一项目显示「已生成 2 张 PNG」。通过 Windows 客户端的「保存 ZIP」下载后，SHA-256 与云端回执一致。单页文件与压缩包中的图片逐字节相同。[两页测试样本](tests/two-pages.pdf)

12 月 7 日复核，Linux 安装包由 r2 升至 r3 后，云机上受管的 DNS 修复程序和单元文件与 r3 归档逐字节一致。再次安装 r3 后，中心、两个在线设备和已有任务均可通过私网查询。手机和 Windows 无需参与服务端重装。
