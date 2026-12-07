# 安装工作台前，四台设备怎么准备

按本人使用的阿里云、Windows、Android 和树莓派 4B 编写。先让设备能访问中心的私网 HTTPS 地址，再让需要上外网的设备验证自己的 Clash 规则。随后安装各自的[工作台软件](../README.md)。同一设备可沿用已生效的配置。Windows 和树莓派已完成跨机任务验收。华为手机已用 Wi‑Fi 和 4G 分别同步实际阿里云私网中心，Android 10 模拟器用于新版交互验收。[验收记录](verification.md)

| 设备 | 先配 Tailscale | 再配 Clash／Mihomo | 随后安装的工作台软件 |
|---|---|---|---|
| 阿里云 Linux | 加入本人私网，提供中心的私网域名和 HTTPS 入口 | 云端检索或模型需要代理时，配置服务器自己的本机代理 | 无界面服务端 |
| Windows x64 | 用 Windows 客户端加入同一私网 | 沿用已有客户端与订阅，验证工作台私网域名分流 | 带独立窗口的桌面安装包，按需启用本机执行端 |
| Android 手机 | 常开 Clash 时，用兼容的 Mihomo 客户端同时接入 Tailscale | 私网中心和公网订阅在同一个客户端内分流 | 签名 APK，从手机桌面图标打开 |
| 树莓派 4B | 安装适合当前 Raspberry Pi OS 的 Tailscale 并入网 | 只做板上测试时可省。板上进程要通过代理查资料或访问模型时，再配本机 Mihomo | 匹配系统架构的无界面执行端 |

### 1. 在阿里云准备中心入口

1. 在服务器运行 `cat /etc/os-release`、`uname -m` 和 `getconf LONG_BIT`。Debian／Ubuntu 再看 `dpkg --print-architecture`，RPM 系统可看 `rpm --eval '%{_arch}'`。记下发行版和用户空间架构，在官方列表选择相应安装包。下列示例适用于官方安装脚本支持、采用 systemd 的发行版。若当前阿里云镜像未被识别，选官方对应架构的静态包，按其 Linux 安装页部署随附服务。[Tailscale Linux 安装](https://tailscale.com/docs/install/linux) · [官方稳定包](https://pkgs.tailscale.com/stable/)
2. 新装时依次运行下面命令。根据首次登录提示，用自己的 Tailscale 账号授权设备。已有在线节点先用 `tailscale status` 查看，可直接复用。记下中心在设备列表里的完整域名和 Tailscale IP。

```sh
curl -fsSL https://tailscale.com/install.sh -o tailscale-install.sh
sh tailscale-install.sh
sudo systemctl enable --now tailscaled
sudo tailscale up
tailscale status
tailscale ip -4
```

3. 在 Tailscale 管理端确认 MagicDNS 和 HTTPS 证书可用，私网访问策略允许本人的客户端及执行端访问中心 TCP 443。各设备保持「无出口节点」，公网继续走各自的 Clash 规则。工作台的后端端口规划为服务器回环地址 `127.0.0.1:8765`，无需为它开放阿里云公网入站。[MagicDNS](https://tailscale.com/docs/features/magicdns) · [Tailscale Serve](https://tailscale.com/docs/reference/tailscale-cli/serve)
4. **验证私网 HTTPS。** 在云机执行 `tailscale serve status`。如已配置工作台，直接从另一台设备访问中心完整域名下的 `/api/v1/health`。新节点可以先做下面的临时测试，其他设备应收到 `antou-network-ok`，测完按 Ctrl+C。若阿里云申请证书时提示解析发证域名超时，运行工作台服务端安装程序，它会检查云机收到的两台阿里云 DNS 地址与 Tailscale 过滤规则。匹配才提示修复。Tailscale 账号内启用 HTTPS 一次，同一云机上的修复随系统服务保留。[服务端安装](../packaging/linux/INSTALL.md) · [Tailscale HTTPS 证书](https://tailscale.com/docs/how-to/set-up-https-certificates) · [临时静态文本](https://tailscale.com/docs/reference/tailscale-cli/serve)

```sh
sudo tailscale serve --https=443 text:antou-network-ok
```

5. **需要代理的云端任务。** 若已有可用 Mihomo，记录其实际 HTTP 或混合端口。新装时从官方发行页选择匹配架构的内核，在本机把完整配置放入 `/etc/mihomo/config.yaml`，其中引用自己的订阅或节点，并选定代理组和分流规则。只有订阅地址时，在客户端导入，或在完整配置中用 `proxy-providers` 引用。仅供本机使用的端口绑定回环地址。按官方示例创建 systemd unit 后，可用下面的命令校验配置和服务状态。[Mihomo 发行包](https://github.com/MetaCubeX/mihomo/releases) · [Linux 服务安装](https://wiki.metacubex.one/en/startup/service/) · [混合代理端口](https://wiki.metacubex.one/config/inbound/port/)

```sh
sudo /usr/local/bin/mihomo -t -d /etc/mihomo
sudo systemctl daemon-reload
sudo systemctl enable --now mihomo
systemctl is-active mihomo
```

### 2. 在 Windows 同时保留私网和日常代理

1. 安装官方 Windows Tailscale，托盘图标中登录同一账号。已登录时，在 PowerShell 运行 `tailscale status`，确认能看到中心，再执行 `tailscale ping 中心设备名`。出口节点保持「无」。[Windows 安装](https://tailscale.com/docs/install/windows)
2. 打开平时使用的 Clash 客户端。首次使用时导入本人订阅、选择常用节点并启用规则模式。记录界面显示的 HTTP 或 mixed 监听端口。如果使用普通系统代理，在绕过列表加入中心完整域名和私网地址。若使用 TUN，给中心的 Tailscale IPv4（/32）及使用中的 IPv6（/128）保留 Tailscale 路由，同时让本人的私网域名使用 Tailscale DNS。需要访问整个私网时再按实际情况添加对应网段。后台执行端需要稳定使用代理时，显式填本机代理地址。[Tailscale 与其他 VPN 共存](https://tailscale.com/docs/reference/faq/other-vpns) · [Mihomo TUN 路由排除](https://wiki.metacubex.one/en/config/inbound/tun/)
3. 在 Clash 正在运行时，用下列 PowerShell 命令完成两项检查。按提示填自己的地址，不填写订阅链接或模型密钥。第一项应返回中心预设的标记，第二项应在本机 Clash 的连接记录里命中预期规则。示例公网目标可换成你实际要检索、应走代理的公开资料页。

```powershell
$centerUrl = Read-Host '云机显示的完整 HTTPS 测试地址'
$proxyPort = Read-Host '本机 Clash 的 HTTP 或 mixed 端口'
curl.exe --noproxy "*" --fail --show-error --max-time 15 $centerUrl
curl.exe --proxy "http://127.0.0.1:$proxyPort" --noproxy "localhost,127.0.0.1" --head --show-error --max-time 15 https://example.org/
```

### 3. 在 Android 同时使用日常订阅和工作台私网

1. **平时常开 Clash** 时，在手机网络客户端的「关于」查看实际 Mihomo 内核版本，在配置页确认能保存自定义节点和规则。Mihomo 自 v1.19.25 提供 Tailscale 出站，客户端也须允许配置它。保留现有订阅，优先用持久覆写添加下面的节点与规则，以免订阅刷新覆盖。这里的两段分别是列表条目。[Mihomo Tailscale 出站](https://wiki.metacubex.one/config/proxies/tailscale/) · [功能起始版本](https://github.com/MetaCubeX/mihomo/releases/tag/v1.19.25)

```yaml
# 添加到现有 proxies 列表
- name: antou-tailnet
  type: tailscale
  hostname: antou-phone
```

```yaml
# 添加到现有 rules 列表顶部，用中心真实域名和地址替换占位符
- DOMAIN,CENTER_FQDN,antou-tailnet
- IP-CIDR,CENTER_IPV4/32,antou-tailnet,no-resolve
# 中心也使用 IPv6 时增加下一行
- IP-CIDR6,CENTER_IPV6/128,antou-tailnet,no-resolve
```

2. 在同一客户端选择规则模式，授予系统 VPN 权限，并按 Mihomo 的首次认证提示加入自己的 Tailscale 私网。该出站可在第一次规则命中时才启动。核对设备列表中的 `antou-phone` 已授权访问中心，私网域名解析走私网，公网订阅规则照常工作。独立 Tailscale App 和 Mihomo 都要求系统 VPN 时，仅让这个组合客户端占用它。若现用客户端不支持上述配置，可换兼容客户端。只需要私网的手机也可直接使用官方 Tailscale App。[Android VPN](https://developer.android.com/develop/connectivity/vpn) · [官方 Android Tailscale](https://tailscale.com/docs/install/android) · [Mihomo 规则](https://wiki.metacubex.one/config/rules/)
3. **安装前**，在 Wi‑Fi 和移动数据上分别验证公网目标命中原有订阅规则。客户端支持自定义连通性测试时，把中心临时 HTTPS 地址指定给私网出站，检查结果及规则命中。如果它没有此入口，先保存分流规则，安装工作台后从首次连接页触发私网连接并完成授权。**安装后**，点工作台图标，在应用内连接中心并上传一个文件，再切移动数据从私网 HTTPS 入口读回。第三方首次账号授权可能会打开其登录页面。

### 4. 在树莓派 4B 准备执行端网络

1. 运行 `cat /etc/os-release` 和 `dpkg --print-architecture`。Raspberry Pi OS 返回 `arm64` 时选 64 位包，返回 `armhf` 时选适配 Pi 4B 的 32 位包。内核显示 `aarch64` 的机器也可能装着 32 位用户空间，以系统软件包架构为准。[Raspberry Pi OS](https://www.raspberrypi.com/documentation/computers/os.html)
2. 按第 1 节的 Linux 步骤安装 Tailscale，授权同一账号，运行 `tailscale status` 和 `tailscale ping 中心设备名`。在板上用下面第一项检查私网 HTTPS。完成这个检查即可部署只领取本地测试任务的执行端。
3. 需要由板端访问外部模型或资料时，给板子安装或复用相应架构的 Mihomo。新装使用第 1 节的配置及 systemd 方法，然后运行第二项。它应命中**板上**的代理记录。云机也用相同方法检查自己的出口。把命令中的测试域名和端口换成实际值。

```sh
curl --noproxy '*' --fail --show-error --max-time 15 'https://CENTER_FQDN/'
curl --proxy 'http://127.0.0.1:PROXY_PORT' --noproxy 'localhost,127.0.0.1' --head --show-error --max-time 15 'https://example.org/'
```

### 5. 交接给工作台安装程序

- **中心**安装对应 Linux 包。在全新的 Serve 配置中，后端已监听回环端口后可用 `sudo tailscale serve --bg http://127.0.0.1:8765` 挂接正式 API。已有 HTTPS 服务时按其现有配置接入。临时标记、私网连通和正式工作台登录分别验收。
- **Windows 和 Android** 分别安装桌面软件和签名 APK，在应用内填中心完整地址并登录。Windows 安装后从开始菜单打开。手机可直接点安装包，也可在已授权 USB 的开发机用 `adb -d install -r 安装包路径.apk` 装入，随后断开 USB 验证外出流程。只操作项目、对话和资料时，这两端只需界面客户端。
- **执行设备**用专属凭据配对，由其进程检查中心与外网目标。Linux 服务和 Windows 执行端使用各自实际运行账号的网络设置，代理端口取自运行它的那台设备。安装包、签名、系统服务和协议细节见[技术方案](architecture.md)。

| 现象 | 首先检查 |
|---|---|
| 能 ping 中心，HTTPS 仍打不开 | 完整域名、私网 DNS、443 访问策略、证书与 Serve 状态。HTTPS 验证使用域名并保留证书校验。 |
| Windows 或 Linux 只在开启 TUN 后断开 | 中心地址路由、私网域名 DNS 和规则优先级。 |
| 安卓连上订阅后工作台不可达 | 系统当前活动的 VPN、Mihomo 内核、私网出站授权，以及中心域名是否实际命中该出站。 |
| 能读取已存项目，云端检索或设备模型请求失败 | 到实际执行节点检查代理端口、节点规则、目标服务及凭据。公网返回 401／403 要分别核对服务授权，单看公网 IP 无法证明任务来自哪台设备。 |
