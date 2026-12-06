# 工作台（Crafting Table）

工作台让手机和电脑进入同一个个人 AI 项目。云端保存对话、资料和任务，需要特定设备时，由那台设备执行并把结果送回项目。

[源码与使用说明](crafting-table/) · [0.1.2 安装包](https://github.com/Ann5t/nexus/releases/tag/crafting-table-v0.1.2) · [短 PRD](crafting-table/docs/工作台-产品定义-v0.7.docx)

## Nexus 1.x

一个分布式的个人执行网络：**一台机器做入口，所有设备做手脚。**

你在浏览器（或手机）里说一句话，它自己判断该找哪台机器、把命令发过去、把结果拿回来。
Windows 那台跑 ANSYS，树莓派那台读 GPIO，云上那台做长期任务——**你现在面对的只有一个对话框**。

```
        ┌──────────────┐
        │   浏览器 / 手机  │
        └──────┬───────┘
               │ HTTP（带 token）
        ┌──────▼───────┐
        │    nexusd     │  ← 一个二进制：hub + 本机 agent + 前端
        │  注册表 调度   │
        │  记忆 策略 审计 │
        └──┬────┬───┬──┘
    TCP/NDJSON  │   │
    ┌───────────▼┐ ┌▼──────────┐ ┌▼─────────┐
    │  Windows   │ │ 树莓派 aarch64 │ │ 以后任何设备 │
    │ ANSYS/GUI  │ │ GPIO/编译   │ │  ...      │
    └────────────┘ └───────────┘ └──────────┘
```

## 现在能做什么

| 能力 | 状态 | 怎么说 |
|---|---|---|
| 跨设备派任务 | ✅ | `在树莓派上跑 uname -m` |
| 能力匹配 | ✅ | `os=windows AND tag:rpi`（支持 `*` 通配） |
| 任务流式输出 | ✅ | 边跑边看 stdout |
| 取消 / 超时 | ✅ | 杀掉整棵进程树；每条任务有自己的超时 |
| 记忆 | ✅ | `记住：xxx`，全局 markdown，可编辑 |
| 文件传输 | ✅ | 推到设备、从设备拉回（单次 8 MB） |
| 截图 | ✅ | `截图` → 存 PNG，可回传 |
| 定时任务 | ✅ | `定时 0 8 * * * 在 windows 上跑 echo hi` |
| 工程软件适配器 | ✅ | YAML 定义命令/参数/产物/解析规则 |
| 危险命令分级 | ✅ | L0 只读 / L1 可逆 / L2 需确认 / L3 直接拦 |
| GUI 动作 | ⚠️ | `点击 100 200`、`输入 xxx`，**每次都要确认** |
| 审计 | ✅ | 谁在什么时候动了什么，JSONL |
| 急停 | ✅ | 一键取消所有任务并拒绝新任务 |
| 检索 | ✅ | `搜 应力` → 记忆 + 任务 + 适配器一起搜 |
| 趋势 | ✅ | 最近 12 小时任务量的字符柱状图 |
| 通知 | ✅ | Webhook，去重 + 免打扰 |
| 定时简报 | ✅ | `定时简报 0 8 * * *`，到点推到提醒与 Webhook |
| 幂等与重试 | ✅ | 同 key 10 分钟内只跑一次；失败按适配器预算重试 |
| 导出脚本 | ✅ | 任务详情里「下载脚本」，出 .ps1/.sh |
| 指标 | ✅ | `/api/metrics`，Prometheus 文本 |
| 观看窗口标题 | ❌ | 受限令牌下读不到，见"已知限制" |
| 视觉理解 | ❌ | 图片能存能看，但"看懂"还没接 |

## 装

三种都从 [Releases](https://github.com/Ann5t/nexus/releases) 拿。

**Windows**

```
nexus-setup-1.1.8.exe   →  双击，下一步到底
```

装完开始菜单有个 "Nexus Hub"，点开会打印一个带 token 的网址。

**Linux（amd64 / arm64）**

```bash
sudo dpkg -i nexus-hub_1.1.8_amd64.deb     # 当入口
sudo dpkg -i nexus-agent_1.1.8_arm64.deb   # 当节点
```

hub 装完自动启动：`systemctl status nexusd`，token 在 `journalctl -u nexusd` 里。
节点需要先填 hub 地址：`echo 'HUB=127.0.0.1:9500' | sudo tee /etc/nexus/agent.conf`，然后 `sudo systemctl enable --now nexus-agent`。

**安卓**

```
nexus-1.1.8.apk  →  允许"未知来源"后安装 → 填 hub 地址和 token
```

手机端是个 WebView 壳，不跑 agent——**它负责看和指挥**。

手机连电脑上的 hub（USB 最省事，不用管防火墙）：

```bash
adb reverse tcp:8080 tcp:8080      # 手机 127.0.0.1:8080 → 电脑 8080
```

APP 里填 `http://127.0.0.1:8080` 和启动日志里的 token。走 Wi-Fi 就把地址换成电脑的局域网 IP。

窄屏下界面是单栏：左上角 **≡** 拉出抽屉（会话 / 六个面板 / 设备列表），顶栏右侧是**急停**。

## 五分钟上手

1. 起 hub：`nexusd 8080`，日志里那行 `http://127.0.0.1:8080/?token=...` 用浏览器打开；
2. 说：`跑 echo hello`。本机 agent 会执行，输出出现在卡片里；
3. 加设备：说 `添加设备`，拿到配对码，在另一台机器上跑
   `nexus-agentd --hub <hub地址>:<hub端口> --code <码>`；
4. 说 `设备` 看在线情况，说 `在 <名字> 上跑 <命令>` 指定机器。

## 常用命令

| 你说 | 它做什么 |
|---|---|
| `跑 <命令>` | 本机执行 |
| `在树莓派上跑 <命令>` | 按名字/标签找设备 |
| `os=windows 上跑 <命令>` | 按能力表达式找 |
| `截图` | 抓屏，存到 artifacts/ |
| `记录一下：xxx` / `记住：xxx` | 写进记忆 |
| `添加设备` | 出配对码 |
| `定时 0 8 * * * 在 windows 上跑 echo hi` | 定时任务 |
| `跑适配器 ansys.static` | 用 YAML 适配器跑 |
| `搜 xxx` | 记忆 + 任务 + 适配器一起搜 |
| `趋势` / `简报` / `审计` | 看历史 / 24h 摘要 / 操作记录 |
| `点击 100 200` / `输入 xxx` | GUI 动作（L2，需确认） |
| `急停` / `恢复` | 全局刹车 |
| `定时简报 0 8 * * *` | 每天推一次简报 |
| `$ <命令>` | 直接跑（手机打不了中文时用） |

## 开发

```bash
cd nexus-rs
cargo test          # 112 个测试
cargo clippy --all-targets -- -D warnings
```

打安装包：

```powershell
.\app\dist.ps1      # Windows + Linux arm64 → dist/
```

CI（GitHub Actions）在推 `v*` 标签时自动产出全部安装包并挂到 Release。

## 仓库结构

```
nexus-rs/crates/
  nexus-protocol   信封与能力表达式（无 IO）
  nexus-hub        注册表 + 调度 + 策略闸门
  nexus-agent      执行、截图、GUI 动作
  nexusd           守护进程：hub + 本机 agent + HTTP/UI
  nexus-agentd     纯节点二进制
  nexus-store      redb 持久化
  nexus-memory     记忆（markdown）
  nexus-duty       值班简报
  nexus-policy     L0-L3 分级
  nexus-cron       cron 解析
  nexus-notify     通知策略
  nexus-adapter    YAML 适配器
  nexus-metrics    Prometheus 文本
  nexus-search     统一检索
  nexus-audit      审计
  nexus-trend      按小时聚合
  nexus-attach     附件校验
nexus-rs/web/      前端（编进二进制）
android/           安卓壳
adapters/          YAML 适配器示例
docs/              设计语言 / 协议 / 验收清单 / 交付说明
```

## 已知限制（写清楚，不藏）

- **窗口标题读不到**：受限令牌（沙箱跑）下 `MainWindowTitle` 全空；正常安装的 daemon 不受影响。GUI 动作因此采用"直接发坐标"的方式。
- **视觉理解未接**：图片能上传、能显示，但不会"看懂"。别指望它解释截图。
- **文件单次 8 MB**：大模型文件要靠分片，还没做。
- **通知只有 Webhook**：邮件/IM 需要自己搭接收端。
- **没有账号体系**：一个 token 就是全部权限，适合个人用，不适合多人共享。

## 许可

私有项目，未授权。

- HTTP 接口一览：[docs/API.md](docs/API.md)

- 交付结论与证据：[docs/结论.md](docs/结论.md)
