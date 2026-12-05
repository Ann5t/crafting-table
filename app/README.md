# app/ —— 工具与验收脚本

这个目录放"围着产品转"的东西：打包、验收、压测、诊断。产品代码在 `nexus-rs/`、
`android/`、`desktop/`。

## 验收 / 压测

| 脚本 | 干什么 | 怎么跑 |
|---|---|---|
| `audit_api.py` | 20 项接口验收（记忆、执行、文件、审计链、急停、令牌…） | `python app/audit_api.py <hub> <token文件> <节点id> [--no-rotate]` |
| `e2e_check.py` | 冷启动主路径 9 步（CI 用） | `python e2e_check.py nexus.token e2e.txt` |
| `e2e_chunks.py` | 分片上传 + 断点续传 | `python e2e_chunks.py <hub> <节点> <路径> <MB> [停在第几片]` |
| `e2e_bigfile.py` | 大文件经 hub 往返 | `python e2e_bigfile.py <hub> <节点> [路径]` |
| `e2e_direct.py` | 点对点直传 | `python e2e_direct.py <hub> <源节点> <目标节点> <源路径> <目标路径> [目标地址]` |
| `e2e_sync.py` | 两台 hub 对等同步 | `python e2e_sync.py`（自己拉起两个 hub） |
| `load_test.py` | 并发 N 个任务，查串台 | `python app/load_test.py <hub> <token文件> [N] [节点]` |
| `soak.py` | 长时间浸泡（成功率 + RSS） | `python app/soak.py <hub> <token文件> [分钟]` |
| `probe.ps1` / `probe.sh` | 单机自检：会话、进程数、窗口数 | `powershell -File app/probe.ps1` |

**token 怎么给**：优先 `NEXUS_TOKEN` 环境变量。Windows 上 `nexus.token` 是 DPAPI 密文，
普通脚本读不出来——`app/nexuscli.py` 会提示你改用环境变量。

## 清单维护

| 脚本 | 干什么 |
|---|---|
| `count_status.py` | 数 `docs/验收清单.md` 的 ✅/⚠️/❌ 并回写统计行 |
| `dump_checklist.py` | 导出 40 条为 TSV，便于逐条核对 |
| `list_non_ok.py` | 只列非 ✅ 的条目 |

## 打包 / 发布

| 脚本 | 干什么 |
|---|---|
| `release.py` | 改版本号：`python app/release.py 1.2.0`（一次改全仓库） |
| `dist.ps1` | Windows：编 debug/release 并汇总产物 |
| `build-arm64.sh` / `build-linux-x64.sh` | WSL 里交叉编译 Linux 版 |
| `build-deb.sh` | 用已编好的二进制打 deb |
| `installer.iss` | Inno Setup 脚本（Windows 安装包） |
| `nexusd.service` / `nexus-agent.service` / `install.sh` | Linux systemd 部署 |
| `run-hub.cmd` | Windows 启动脚本（安装包会放进启动项） |
| `make_icon.py` | 生成 desktop 的图标 |

## 诊断

| 文件 | 用途 |
|---|---|
| `DESIGN.md` | 早期设计记录与踩坑清单（视觉规范以 `docs/设计语言.md` 为准） |
| `webhook_sink.py` | 本地假 webhook，验证通知推送 |
| `tailscale.list` | Tailscale 源配置（阿里云上装的） |
| `pi-crontab.txt` | 树莓派开机自启的 crontab 行 |
| `p4.png` / `phone-shot.png` / `v1-brief2.png` | 文档引用的真机截图 |

## 约定

- **别在脚本里假设"只有一台节点"或"只有一个平台"**：按目标节点自己的系统挑路径，
  按节点 id 精确选目标（这两个坑都踩过）。
- 脚本失败时先怀疑脚本：三轮里出现过"脚本自己错了导致产品被误判"。
| cleanroom.py | **从零安装演练**：只下载发布资产，在空目录里起 hub+节点，跑命令/传文件 | python app/cleanroom.py 1.1.8 |
