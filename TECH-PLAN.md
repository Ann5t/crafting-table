# Nexus 技术方案 v0.2（定稿）

> 一句话：**一个 Rust 单二进制 `nexusd`，装在所有设备上**；同一个二进制用参数决定它是"值班的"还是"干活的"；界面是它自己 serve 的一张网页。

---

## 1. 选型表

| 层 | 选型 | 为什么 | 否掉了什么 |
|---|---|---|---|
| 语言 | **Rust 2024**（1.99） | 单二进制、交叉编译到 aarch64/x64/Windows、无运行时依赖、常驻 20–40 MB | Python（原型够用，装到树莓派上要带解释器）、Go（GC 与交叉编译体积） |
| 异步 | tokio 1.x | 事实标准，长连接、超时、进程管理都齐 | async-std |
| HTTP/WS | axum 0.8（自带 ws） | 同一个端口既能 serve 网页又能跑 WS；生态成熟 | actix（重）、hyper 裸写（费时） |
| 序列化 | serde + serde_json | 协议 v1 用 JSON，人能读、好调试 | protobuf（现在过度设计） |
| 存储 | SQLite（rusqlite，bundled） | 单文件、WAL、跨平台；不需要装数据库 | Postgres（单机不需要） |
| 记忆 | Markdown 文件 + git | 可读、可 diff、可同步；SQLite 只存索引 | 向量库（v0 不需要） |
| 日志 | tracing + tracing-subscriber | 结构化、可过滤 | log4rs |
| CLI | clap 4 | 子命令、补全 | 手写 |
| 前端 | 原生 HTML/CSS/JS，`include_dir!` 编进二进制 | 零构建、零依赖、一个文件走天下 | React/Vue（多一层构建链） |
| 桌面壳（后） | Tauri 2 | 复用同一套网页，安装包 ~10 MB | **Electron（150–200 MB / 300 MB 内存，不做）** |
| 移动端（后） | PWA | 不加壳、不发版 | 原生双端（维护两套） |
| 打包 | cargo-zigbuild + GitHub Actions matrix | 一次出四个平台 | 手工交叉编译 |

**唯一否掉的"看起来合理"的选择是 Electron**：它假设 UI 和逻辑在同一台机器、打包成一个 App；我们的模型是「一个 daemon + 多个瘦客户端」，UI 只是 daemon 的窗口。

---

## 2. 进程与角色

**前置假设（重要）：网络是给定的。** Nexus 不负责 NAT 穿透、不打洞、不做 VPN、不管理网络拓扑。
只要每个节点能**出站访问到 Hub 的地址**（域名 / 内网 IP / tailnet 名都行），Nexus 就能工作。
这条路要是不通，属于部署问题，不属于本软件的问题——启动时会直接报"连不上 Hub"，不去猜。

同一个二进制，三个子命令：

```
nexusd run          # 默认：既是入口，也是执行者（本地优先）
nexusd hub          # 只当值班节点：注册表、调度、审计、推送
nexusd join <addr>  # 接入某个 hub，当纯执行节点
```

- **角色不是身份**：`hub` 只是"常开 + 有固定地址"的那一台，谁常开谁当。
- **本地优先**：`run` 模式下，能在本机执行的任务绝不外发。
- **出站连接**：所有节点主动连 hub，hub 从不反连（NAT/防火墙友好）。

---

## 3. 代码结构

```
nexus-rs/
├── Cargo.toml                 # workspace
├── crates/
│   ├── nexus-protocol/        # 信封、能力表达式、错误码（无 IO，纯逻辑）
│   ├── nexus-hub/             # 注册表、调度器、任务状态机、审计
│   ├── nexus-agent/           # 执行器、进程树、文件、GUI 桥（后）
│   ├── nexus-store/           # SQLite + 记忆仓库
│   └── nexusd/                # 二进制入口（clap 子命令）
├── web/                       # 前端源码（build 时 embed）
└── tests/                     # 契约测试
```

**铁律**：`nexus-protocol` 不依赖任何 IO。协议改错一处，全网不兼容，所以它必须有最高的测试密度。

---

## 4. 协议 v1（冻结）

传输：WebSocket，节点出站；文本帧 JSON（v1），大 payload 走二进制帧。

```json
{
  "v": 1,
  "type": "job.dispatch",
  "id": "msg_7f3a9c21",
  "seq": 42, "ack": 41,
  "ts": 1796460881.12,
  "corr_id": "J-001",
  "payload": { "cmd": "make -j4", "timeout_s": 600 }
}
```

- **事件**：`node.hello` / `node.welcome` / `node.heartbeat` / `job.dispatch` / `job.cancel` / `step.stdout` / `step.progress` / `step.result` / `step.reject`
- **能力表达式**：`os=windows AND tag:ansys AND NOT tag:sim`（支持括号、AND/OR/NOT）
- **可靠性**：每条消息带 `seq`，接收方按 seq 去重；断线重连从最小未确认 seq 重放；带副作用的步骤必须带幂等键
- **错误码**：沿用现有表（`E_AUTH_*` / `E_NODE_*` / `E_JOB_*` / `E_POLICY_*` / `E_FILE_*`）

---

## 5. 数据模型

SQLite（`~/nexus/nexus.db`，WAL）：

| 表 | 关键字段 |
|---|---|
| devices | id, os, arch, tags, caps_json, status, last_seen |
| jobs | id, title, status, created_at, finished_at |
| job_steps | id, job_id, node_id, cmd, status, attempt, exit_code |
| job_events | id, job_id, seq, type, payload_json, ts |
| artifacts | id, job_id, name, size, sha256, path |
| thread | id, kind, role, text, ts（网页上的对话） |
| audit | id, actor, action, target, prev_hash, hash |

记忆不进库：`~/nexus/memory/*.md`，用 git 同步；库里只存文件名与摘要索引。

---

## 6. 里程碑

| 阶段 | 交付 | 验收 |
|---|---|---|
| **R0**（现在） | workspace + protocol + hub/agent 最小闭环 + 网页 embed | `nexusd run` 起一个进程，网页能派任务给本机并看到流式输出；替换现有 Python 服务 |
| R1 | 三台真机（Windows / WSL / 树莓派）+ 手机 adb 桥 | 四个节点同时在线，跨设备派任务 |
| R2 | 会话持久化 + 记忆 + 每日简报 | 重启后对话还在；记忆可增删改查 |
| R3 | Tauri 壳 + MSI/deb 安装包 | 双击安装、开机自启 |
| R4 | 模型接入（tool calling） | 说人话就能派活 |

---

## 7. R0 的提交清单（我会按这个顺序写）

1. `Cargo.toml` workspace + `nexus-protocol`（信封、能力表达式、错误码，带单测）
2. `nexusd run`：起 axum，serve 网页 + `/api/state` + `/api/message`
3. `nexus-agent`：本机执行器（进程树、超时、流式 stdout）
4. `nexus-hub`：内存注册表 + 调度（先用内存，R2 再落库）
5. 替换：停掉 Python 服务，`nexusd run` 接管 8080
6. 契约测试：把 `lab/` 那套场景改写成 Rust 集成测试

---

## 8. 明确不做（v0.x）

- **网络层**：不做 NAT 穿透、不做 VPN/mesh、不内置 Tailscale、不做打洞与中继选路
- Electron / 自研 GUI 框架
- 多租户、公开 SaaS
- Kubernetes / 容器编排（我们的"节点"是物理设备，不是 Pod）
- v0 阶段不接向量数据库、不做 RAG
- 不改协议的情况下不做二进制协议（等 JSON 成为瓶颈再说）
