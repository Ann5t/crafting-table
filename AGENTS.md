# 工作台开发约定

产品定义见[短 PRD](docs/工作台-产品定义-v0.7.docx)。Rust 开发遵循[产品与架构](docs/architecture.md)，验收以[验证记录](docs/verification.md)为准。Windows 与 Android 的交互改动在独立应用中交付。[Python 网页原型](legacy/python/README.md)用于对照旧版行为及复验数据迁移。

需求用「用户在什么情况下想完成什么、怎样看出已完成」写入验收表。Rust 评审逐项检查所有权、复制、错误处理和涉及热路径的分配，并用发布构建测量。[Job Stories](https://github.com/phuryn/pm-skills/blob/main/pm-execution/skills/job-stories/SKILL.md) · [Rust Best Practices](https://github.com/apollographql/skills/blob/main/skills/rust-best-practices/SKILL.md)

- 每次改动都检查代码是否可以更简单。复用现有逻辑，让模块围绕明确职责组织。新增依赖、并发任务、缓存或公共抽象时说明它解决的具体问题。
- 热路径优先借用数据，检查重复拷贝、无界队列、重复网络连接及阻塞异步执行器的 I/O。大文件流式传输，设备并发有上限。可恢复失败返回有上下文的错误。
- Rust 工作区建立后，每次合并前执行下面三个检查。变更网络、队列、解析或文件路径时，用 release 构建复测对应性能用例。Windows 和实际使用的 Linux 用户空间架构分别构建。

```text
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features --locked -- -D warnings
cargo test --workspace --all-features --locked
```

- 评审记录说明本次消除或引入了哪项复杂性，受影响的行为如何验证，哪些性能结论有实测数据。现阶段 Python 实现的行为沿用其启动说明与回归测试。
