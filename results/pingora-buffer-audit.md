# Pingora 底座 Buffer 专项审计报告

| 项目 | 内容 |
|---|---|
| 审计日期 | 2026-11-21 |
| 审计对象 | PingWAF 数据面底座依赖 Cloudflare **Pingora** 的 L4 Buffer（读缓冲）实现 |
| 触发背景 | 动态内存剖析发现"每连接 64 KiB 读缓冲"为逐请求最大分配来源（见 `results/agent-memory-profile-47.88.23.193.md` Top1）；需核查上游是否已有更优实现及是否应升级 |
| 审计方式 | 只读核查：workspace 依赖文件、本地 crate 源码、crates.io API、GitHub tag/commit/compare/源码 |
| 结论性质 | 仅评估与建议，**未执行任何依赖升级或 Git 提交** |

---

## 0. 结论摘要

1. **当前 Pingora 全系列锁定 `0.9.1`，而这正是 crates.io 上的最新发布版**（2026-11-03）。版本本身没有落后。
2. **当前版本的读缓冲是 `64 KiB` + `BufReader` 立即分配**（`DEFAULT_L4_READ_BUFFER_SIZE = 64 * 1024`），与动态剖析发现的热点完全一致。**用户提示的"32 KiB + `BytesMut` 延迟分配"并不属于当前 0.9.1。**
3. **上游 `main` 分支确已实现 `32 KiB` + `BytesMut` 延迟分配**（commit `f8ecae9093`，2026-10-27），但**尚未包含进任何发布版**——它是对当前热点的一次上游官方修复。
4. **不建议为了这个 Buffer 优化直接切换到 `main`/git 依赖**：`main` 相对 0.9.1 已有 **67 个未发布提交**，其中包含 response filter 异步化等潜在不兼容变更，回归风险高。
5. **推荐路径**：首选**等待包含该改动的下一个正式发布版**；短期若需缓解，可在 pingap 侧通过**可选配置**把读缓冲从 64 KiB 降到 32 KiB（不改版本、默认不变，但只能减少预留容量、无法获得延迟分配）；确有强需求才评估 cherry-pick 单个 commit 并承担补丁维护成本。

---

## 1. 当前 Pingora 版本核查

| 证据来源 | 结果 |
|---|---|
| workspace `Cargo.toml:404` | `pingora = { version = "0.9.1", default-features = false, features = [...] }` |
| `Cargo.lock` | 全部 `pingora-*` crate（core/proxy/http/cache/limits/runtime/timeout/openssl/rustls 等 16 个）均为 **0.9.1** |
| crates.io API（`GET /api/v1/crates/pingora-core`） | `newest_version = 0.9.1`、`max_stable = 0.9.1`、`default_version = 0.9.1`，共 12 版 |

**版本时间线**（crates.io）：

| 版本 | 发布日期 | 是否当前使用 |
|---|---|---|
| **0.9.1** | 2026-11-03 | ✅ 当前（最新发布版） |
| 0.9.0 | 2026-09-09 | — |
| 0.8.1 | 2026-06-04 | — |
| 0.8.0 | 2026-03-02 | — |
| 0.7.0 | 2026-01-30 | — |

**结论**：当前已使用最新发布版，**无法通过常规 `cargo update` 获得更新的 Buffer 实现**。

---

## 2. 读缓冲实现对照（核心核查点）

### 2.1 当前 0.9.1（与热点一致）

来源：0.9.1 tag（`f86ffda5d3`）的 `pingora-core/src/protocols/l4/stream.rs`（经 GitHub contents API 核实），与本地 registry 0.9.0 一致。

```rust
// stream.rs:363 / :370
pub const DEFAULT_L4_READ_BUFFER_SIZE: usize = 64 * 1024;   // 64 KiB
pub const DEFAULT_L4_WRITE_BUFFER_SIZE: usize = 1460;

// stream.rs:34 —— 读缓冲用 tokio BufReader（BufStream 分层）
use tokio::io::{..., BufReader, BufWriter, ReadBuf};
```

- 读缓冲是 `BufReader`（`BufStream`），**立即按 capacity 分配**（每连接 64 KiB）。
- `set_buffer`（`:530`）注释明确："It is only set later because of the malloc overhead in critical accept() path"——即接受连接后才分配，但**仍是每连接一份 64 KiB 立即分配**。
- 这正是动态剖析 Top1：`vec![false; 65536]` / `BufReader::with_capacity`（每连接 64 KiB）。

### 2.2 上游 main（未发布）：32 KiB + BytesMut 延迟分配

来源：commit `f8ecae9093`（2026-10-27，"release empty read buffers while waiting for input"）的 diff。

```diff
-pub const DEFAULT_L4_READ_BUFFER_SIZE: usize = 64 * 1024;
+pub const DEFAULT_L4_READ_BUFFER_SIZE: usize = 32 * 1024;
-use tokio::io::{..., BufReader, BufWriter, ReadBuf};
+use bytes::BytesMut;
+    storage: BytesMut,            // ReadBuffer { storage: BytesMut }
```

行为变化（据上游 main 源码核实）：
- **延迟分配**：`ReadBuffer` 初始 `BytesMut` 容量为 0，**仅当 socket 就绪且确实需要 read-ahead 时**才 `with_capacity(read_capacity)` 分配；空闲/等待中的连接不持有读缓冲。
- **复用与释放**：满 refill 消费后 `clear()` 保留分配复用；短 refill 排空、`Pending`、EOF、错误时释放存储。
- **默认值**：读 64→**32 KiB**，写仍 1460。
- **零容量兼容**：`5b30d71d63`（2026-10-19）保证零容量读缓冲在 tokio 1.54 上工作（对应 workspace `Cargo.toml:465` 注释引用的 `cloudflare/pingora#1059`）。

### 2.3 一致性判定

| 用户提示的设计 | 是否属于当前 0.9.1 | 实际归属 |
|---|---|---|
| 默认读缓冲 **32 KiB** | ❌ 否（0.9.1 为 64 KiB） | 上游 main，`f8ecae9093` |
| **`BytesMut` 延迟分配** | ❌ 否（0.9.1 为 BufReader 立即分配） | 上游 main，`f8ecae9093` |
| 写缓冲默认 1460 | ✅ 是 | 0.9.1 与 main 一致 |
| per-listener `l4_buffer` 可配置 | ✅ 是 | `c0845a8693`（0.9.x 已含） |

**结论**：当前 0.9.1 的读缓冲仍是旧的 64 KiB 立即分配实现；32 KiB + BytesMut 延迟分配是上游**未发布**的改进。

---

## 3. Buffer 相关历史改动梳理

按 commit 时间（`stream.rs` 的提交历史）：

| commit | 日期 | 内容 | 是否在 0.9.1 |
|---|---|---|---|
| `ef234f5baa` | 2025-02-06 | accept 循环避免大缓冲分配（把分配移出 accept 关键路径） | ✅ |
| `c0845a8693` | 2026-05-05 | 新增 per-listener `l4_buffer` 配置（`Listeners::l4_buffer()` builder） | ✅ |
| `ce7461581b` | 2026-06-23 | TimingDigest 暴露 TCP/TLS 建立与 offload 等待时长 | ✅ |
| `5b30d71d63` | 2026-10-19 | 零容量 L4 读缓冲在 tokio 1.54 上兼容 | ✅ |
| `f8ecae9093` | 2026-10-27 | **读缓冲 64→32 KiB + 改 `BytesMut` 延迟分配/释放** | ❌ **未发布** |
| `5104a3e036` | 2026-10-28 | listening endpoint 增加 opt-in accept 限制 | ❌ 未发布 |

---

## 4. 后续更新内容（0.9.1 → main）

`compare 0.9.1...main` 结果：**`diverged`，`main` 领先 67 个提交**（未发布）。其中与升级风险评估相关的代表性改动：

| 方向 | 代表 commit | 风险 |
|---|---|---|
| response filter 异步化 | `018abe093` | **潜在不兼容**（proxy filter 签名/调用约定变化） |
| 自定义 downstream session 参数化 | `6dad9c443` | 中 |
| HTTP parser 兼容层 + 可配置 limits | `5641e50c8` | 中 |
| cache fill 取消/watch（opt-in） | `989ed9730` 等 | 低-中（opt-in） |
| LRU 序列化/条件变更 | `327cc69ce`、`9c5893369` 等 | 低-中 |
| TLS offload 任务 drop 中止 | `4487f7b2a` | 低 |

另外，`CHANGELOG.md` 目前仅更新到 **0.9.0**（0.9.1 未写 changelog）；0.9.0 本身含多项 breaking changes（MSRV 1.85/1.88、`RequestHeader`/`ResponseHeader` 移除 `DerefMut`、Prometheus 拆分为 `pingora-prometheus`、boring 5.x 等），说明该项目** minor 版本间可能引入不兼容变更**，升级需谨慎评估。

---

## 5. 升级评估：结论、风险与建议

### 5.1 是否应升级？

**当前无需升级**——0.9.1 已是最新发布版，没有"落后版本"问题。真正的问题是：**想要的 Buffer 优化（32 KiB + 延迟分配）尚未发布**，所以"升级"在当前只有两条路：等正式发布，或引入未发布代码。

### 5.2 各路径对比

| 路径 | 能否获得 32 KiB+延迟分配 | 风险 | 建议 |
|---|---|---|---|
| **A. 等下一个正式发布版** | ✅ 随发布获得 | 最低 | **首选**。0.9.x 迭代节奏约 1-2 个月，可订阅上游 release |
| **B. 切 `main`/git 依赖** | ✅ 立即获得 | **高**：67 个未发布提交，含 response filter 异步化等不兼容变更；且无 changelog、无法确定稳定点 | **不建议** |
| **C. cherry-pick `f8ecae9093`（+`5b30d71d63`）为 patch** | ✅ 获得 | 中：单个 commit 相对独立，但 `stream.rs` 改动大（+381/-37），需自行解决与 0.9.1 的上下文冲突并长期维护 patch | 仅在有强内存压力且能接受维护成本时考虑 |
| **D. pingap 侧可选 `l4_buffer`** | ⚠️ 只能降到 32 KiB，**无延迟分配** | 低-中：减少每连接预留容量，但小缓冲增加 read syscall（内存换吞吐） | 可作为**短期可选配置**（默认 64 KiB 不变），需做吞吐基准 |

### 5.3 风险要点

- **不兼容变更风险**：`main` 的 response filter 异步化直接影响 pingap 的 proxy filter 实现，若切 git 依赖需要大量适配与回归。
- **不可预测性**：未发布代码无 changelog、无稳定 tag，难以判断引入哪些行为变化。
- **patch 维护成本**：cherry-pick 后每次升级 pingora 都需重新 rebase patch。

### 5.4 升级建议（分阶段）

1. **现在**：保持 0.9.1，不升级。将"每连接 64 KiB"记录为已知、已被上游修复但未发布的成本。
2. **短期（可选）**：若该主机内存敏感，在 pingap 侧增加**可选** `l4_buffer` 读缓冲配置（默认 64 KiB 不变），允许运维降到 32 KiB；**必须配吞吐基准**确认无性能回退，且明确标注这是"内存换吞吐"的可选项。
3. **中期**：订阅 Pingora release，待包含 `f8ecae9093` 的正式版发布后，按正常依赖升级流程升级（同时覆盖 openssl/rustls 构建、代理/TLS/缓存测试、E2E 与 dhat A/B），并保留 `Cargo.lock` 回滚路径。
4. **不建议**：为单一 Buffer 优化切 `main`/git 依赖。

### 5.5 升级验证要求（未来执行时）

- 双 TLS 后端（openssl 与 rustls）构建均通过；
- 代理/TLS/缓存相关单元与集成测试全绿；
- E2E 场景回归；
- dhat A/B 对照：确认读缓冲分配从"每连接 64 KiB 立即分配"变为"32 KiB 延迟分配"，空闲连接不再持有读缓冲；
- 保留 `Cargo.lock` 回滚路径。

---

## 6. 证据附录

| 证据 | 来源 |
|---|---|
| 当前版本锁定 | workspace `Cargo.toml:404`、`Cargo.lock`（16 个 pingora-* 均 0.9.1） |
| 最新发布版 | crates.io API `GET /api/v1/crates/pingora-core` → `newest_version=0.9.1`（2026-11-03） |
| 0.9.1 读缓冲实现 | GitHub contents API `.../l4/stream.rs?ref=0.9.1` → `DEFAULT_L4_READ_BUFFER_SIZE = 64 * 1024`、`use tokio::io::{... BufReader ...}` |
| 32 KiB+BytesMut 改动 | commit `f8ecae9093` diff（`64*1024`→`32*1024`、`BufReader`→`BytesMut`） |
| 改动未进入 0.9.1 | compare `f8ecae9093...0.9.1` = `diverged`（0.9.1 落后该 commit 52 个提交）；0.9.1 源码仍为 64 KiB |
| 未发布改动量 | compare `0.9.1...main` = `diverged`，`ahead_by = 67` |
| per-listener 配置 | commit `c0845a8693`（`Listeners::l4_buffer()` builder） |
| tokio 1.54 兼容 | commit `5b30d71d63`；workspace `Cargo.toml:465` 引用 `cloudflare/pingora#1059` |

**合规声明**：本次审计全程只读（本地文件读取、crates.io/GitHub API 查询），未修改任何源码、依赖或配置，未执行升级，未执行 Git 提交。
