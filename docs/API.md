# HTTP 接口

所有接口都在同一个端口（默认 8080），**每一个都要带令牌**：

```
Authorization: Bearer <token>
```

返回都是 JSON（`/api/metrics` 是 Prometheus 文本，`/api/audit?format=jsonl` 是逐行 JSON）。

> 老接口没有 break 过；新增字段只增不改。v1.1.x 系列全兼容。

---

## 状态与对话

| 方法 | 路径 | 参数 | 说明 |
|---|---|---|---|
| GET | `/api/state` | — | 全量快照：版本、节点、任务、是否急停 |
| POST | `/api/message` | `{text}` | 说一句话，回 `{reply}`（有附件时带 `attachment`） |
| POST | `/api/cancel` | `{id}` | 取消任务（杀进程树） |
| POST | `/api/confirm` | `{id, approve}` | 确认/拒绝 L2 任务 |
| POST | `/api/stop` | — | 急停：之后新任务一律拒绝 |
| POST | `/api/resume` | — | 恢复 |

## 文件

| 方法 | 路径 | 参数 | 说明 |
|---|---|---|---|
| POST | `/api/files/push` | `{expr, path, data_b64}` | 单次 ≤ 8 MB，带 SHA-256 校验 |
| POST | `/api/files/chunk` | `{expr, path, seq, total, sha256, data_b64, whole_bytes?}` | 分片上传，256 KiB/片；`sha256` 是整文件哈希，用于断点续传 |
| POST | `/api/files/pull` | `{expr, path, max_bytes?}` | 从节点拉回，回 `{data_b64, sha256}` |
| POST | `/api/files/direct` | `{from, to, path_from, path_to, host?}` | **点对点直传**：收方开端口、发方直连，hub 只中转控制消息 |
| POST | `/api/upload` | 原始字节 | 上传附件到 hub，回文件名；`GET /uploads/{name}` 取回 |

## 设备

| 方法 | 路径 | 参数 | 说明 |
|---|---|---|---|
| POST | `/api/devices/{id}/rename` | `{name}` | 改显示名 |
| POST | `/api/devices/{id}/tags` | `{tags:[...]}` | 覆盖标签（影响 `tag:` 选择） |
| POST | `/api/devices/{id}/quarantine` | `{on}` | 隔离：不派活，但保持连接 |
| POST | `/api/devices/{id}/kick` | `{on}` | 踢下线：断连 + 拒绝重连 + 取消在跑的任务 |
| POST | `/api/enroll` | `{code, ...}` | 用配对码入网 |

## 记忆

| 方法 | 路径 | 参数 | 说明 |
|---|---|---|---|
| GET | `/api/memory` | — | 列出全部 |
| GET | `/api/memory/{name}` | — | 读一条 |
| PUT | `/api/memory/{name}` | `{body, title?, scope?}` | 写（先过密钥抹除） |
| DELETE | `/api/memory/{name}` | — | 删 |

`scope`：`global` 或 `project:<名字>`。

## 可观测

| 方法 | 路径 | 参数 | 说明 |
|---|---|---|---|
| GET | `/api/audit` | `format=jsonl&limit=` | 审计记录；每条带 `prev` 串成链 |
| GET | `/api/metrics` | — | Prometheus 文本 |
| GET | `/api/trend` | `hours=` | 按时段聚合的成功率/耗时 |
| GET | `/api/search` | `q=` | 搜任务、记忆、适配器 |
| GET | `/api/jobs/{id}/script` | — | 取任务生成的脚本（复现用） |
| GET | `/api/brief` | — | 简报（一次把状态、失败、待办收拢） |
| POST | `/api/clientlog` | `{line}` | 前端错误上报，落到 hub 日志 |

## 提醒与调度

| 方法 | 路径 | 参数 | 说明 |
|---|---|---|---|
| GET | `/api/notices` | — | 提醒列表 |
| POST | `/api/notices/read` | `{ids:[...]}` | 标记已读 |
| POST | `/api/notices/feedback` | `{title, verdict}` | 「别推了」→ 静音标题前缀 |
| GET | `/api/notify` | — | 读 webhook 配置 |
| POST | `/api/notify` | `{url}` | 设 webhook（空串清除） |
| GET | `/api/schedules` | — | 定时任务列表 |
| POST | `/api/schedules` | `{cron, expr, cmd}` | 新增 |
| DELETE | `/api/schedules/{id}` | — | 删除 |

## 适配器

| 方法 | 路径 | 参数 | 说明 |
|---|---|---|---|
| GET | `/api/adapters` | — | 列出已加载的适配器 |
| POST | `/api/run` | `{adapter, params?, expr?}` | 按适配器跑一次 |

## 多 hub 与令牌

| 方法 | 路径 | 参数 | 说明 |
|---|---|---|---|
| GET | `/api/sync/snapshot` | — | 本 hub 的同步快照（记忆 + 设备镜像） |
| POST | `/api/sync/now` | — | 立刻和 `NEXUS_PEERS` 里的 hub 同步一次 |
| POST | `/api/token/rotate` | — | 换令牌，回新令牌；旧令牌立刻失效 |

---

## 页面

| 路径 | 说明 |
|---|---|
| `/` | 网页界面（要带 `?token=`） |
| `/style.css`、`/app.js` | 静态资源 |
| `/uploads/{name}` | 取已上传的附件 |

## 节点侧协议

节点和 hub 之间的 NDJSON 信封协议（`node.hello` / `job.dispatch` / `step.stdout` /
`step.result` / `file.*` …）见本文档上半部分。**节点不需要 HTTP 接口**，它只连 hub 的
TCP 端口（默认 9500）。
