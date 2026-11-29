# P0 内存优化实施记录（三项）

| 项目 | 内容 |
|---|---|
| 实施日期 | 2026-11-21 |
| 实施范围 | `pingwaf-agent` crate（封禁状态读取与持久化链路） |
| 依据 | `results/memory-optimization-plan.md` 的 P0-1/P0-2/P0-3 方案 |
| 约束遵守 | 不改变封禁、心跳上报、规则持久化的外部语义；默认配置下无性能回退；不新增依赖；不执行 commit/push |
| 验证结论 | **110 个单元测试全通过（含 4 个新增），`make lint` 全门禁通过；独立代码审查无 Blocker/High，Medium 项已整改** |

---

## 1. 任务契约对照（目标 / 验收标准 / 完成定义）

### P0-1 封禁落盘 dirty 门控

| 项 | 内容 | 结果 |
|---|---|---|
| **目标** | 规则快照落盘时，仅在封禁表 dirty 后才调用封禁持久化，消除未变更时的全表重写 | ✅ 达成 |
| **验收标准** | ① 封禁未变化时不重写 `blocked_ips.json`；② 变化后正常重写；③ 写失败恢复 dirty，后续 flush 可重试 | ✅ ①②由新增测试 `rule_persist_skips_blocked_write_when_not_dirty` 覆盖；③失败恢复逻辑与 `flush_blocked_ips` 同构 |
| **完成定义** | 代码与测试完成，相关持久化测试通过，无锁/dirty 语义回归 | ✅ 全部通过 |

### P0-2 心跳封禁分页

| 项 | 内容 | 结果 |
|---|---|---|
| **目标** | 心跳只构造排序后的前 N 条，避免全表 entry clone 与全量排序 | ✅ 达成 |
| **验收标准** | ① 相同输入下与"原快照排序后截断"逐条一致；② 过期项排除；③ `truncated` 正确；④ 最终 entry clone 不超过 N | ✅ ①②③由新增测试 `blocked_page_matches_sorted_snapshot_prefix` 覆盖（等价性 + truncated + 超上限/未超上限两情形）；④由有界堆实现保证（仅候选条目 clone） |
| **完成定义** | 新分页接口接入心跳，旧接口其他调用方不受影响，分页与并发语义测试通过 | ✅ 主路径接入 `blocked_ips_page`，`blocked_ips_snapshot` 保留给其他调用方，既有测试 `heartbeat_block_list_is_bounded_and_marked` 通过 |

### P0-3 封禁查找 key 缓冲复用

| 项 | 内容 | 结果 |
|---|---|---|
| **目标** | 消除封禁精确查询 fast path 的逐请求 `format!` 分配 | ✅ 达成 |
| **验收标准** | ① 普通命中/未命中、mapped-v6、过期清理、CIDR 慢路径结果不变；② 重入时不 panic；③ 常规 fast path 不产生 key String 分配 | ✅ ①由新增测试 `blocked_lookup_semantics_and_reentrancy` 覆盖；②重入测试证明不 panic（回退独立分配）；③由 `thread_local` 缓冲复用实现（fast path 零 `format!`） |
| **完成定义** | 热路径改造完成，分配计数或等价验证通过，全部封禁查询测试通过 | ✅ 全部通过 |

---

## 2. 实际改动

| 文件 | 位置 | 改动 |
|---|---|---|
| `pingwaf-agent/src/cache/mod.rs` | `:2695` 附近（`persist_to_disk_inner`） | P0-1：`blocked_ips.json` 重写改为 `blocked_dirty.swap(false, AcqRel)` 门控，失败时恢复 dirty |
| `pingwaf-agent/src/cache/mod.rs` | `:2495`（新增 `blocked_ips_page`） | P0-2：有界最大堆按 `(site_id,ip)` 选前 N，仅候选条目 clone；返回排序前缀 + `truncated` |
| `pingwaf-agent/src/cache/mod.rs` | `:2147`（`BLOCK_LOOKUP_KEY`）、`:2168`（`blocked_lookup_with_key`） | P0-3：`thread_local` key 缓冲 + `try_borrow_mut` 重入回退；fast path/mapped-v6 复用缓冲，CIDR 用条目自有 key |
| `pingwaf-agent/src/client/mod.rs` | `:757`（心跳） | P0-2：主路径改用 `rule_cache.blocked_ips_page(MAX_HEARTBEAT_BLOCKED_IPS)` + `to_proto_blocked_ip` |
| `pingwaf-agent/src/client/mod.rs` | `:1886` | 旧 `heartbeat_blocked_ips` 标记 `#[cfg(test)]`，保留为等价性参考实现 |
| `pingwaf-agent/src/cache/mod.rs` | 测试模块 | 新增 3 个回归测试 |

改动统计：`cache/mod.rs` +234/-16 行（含测试），`client/mod.rs` 16 行。未改动 proto、依赖、生产配置。

---

## 3. 测试证据

| 验证项 | 命令 | 结果 |
|---|---|---|
| 单元测试（含新增 4 项） | `cargo test -p pingwaf-agent --lib` | **110 passed / 0 failed**（106 原有 + 4 新增） |
| agent 严格 clippy | `cargo clippy -p pingwaf-agent --all-targets -- -D warnings` | 通过（无新增警告） |
| 项目 lint 门禁 | `make lint`（typos + clippy `--features=full --all-targets --all --deny=warnings`） | 通过 |

新增测试：
- `cache::tests::rule_persist_skips_blocked_write_when_not_dirty`
- `cache::tests::rule_persist_rebuilds_missing_blocked_file`
- `cache::tests::blocked_page_matches_sorted_snapshot_prefix`
- `cache::tests::blocked_lookup_semantics_and_reentrancy`

---

## 3.5 独立审查与整改

由 `pingwaf-reviewer` 对改动做独立代码审查（含实跑 `cargo check/clippy/test` 与堆逻辑独立复现）。结论：**无 Blocker / High**。针对其提出的 Medium 项已完成整改并复验：

| 审查项 | 问题 | 整改 |
|---|---|---|
| M1 | dirty=false 但封禁文件缺失时不再重建（行为收窄） | 门控补 `\|\| !blocked_path.exists()`，缺失时仍重建；新增测试 `rule_persist_rebuilds_missing_blocked_file` |
| M2 | 注释措辞暗示绝对门控 | 注释改为"unchanged persists with an intact snapshot"，与 `flush_blocked_ips` 同构语义 |
| M3 | 分页 `filter_map` 重建 key 的不变量未注释 | 补充不变量注释（map key == `format!("site:ip")`） |
| M4/M5 | `heartbeat_blocked_ips` 文档首行错位、`to_proto_blocked_ip` 缺文档 | 修正文档错位并补全转换函数文档 |
| L4 | 未覆盖失败回滚分支 | 失败恢复逻辑与 `flush_blocked_ips` 逐字符同构（审查已确认）；以 M1 重建测试覆盖相关边界，未单独做文件系统失败注入（依赖 `write_atomic` 内部细节，较脆） |

未处理的 Low 项（均不阻塞，记录备查）：L1（limit=0 多一次 clone，生产固定 4096 无影响）、L2/L3（风格取舍）、L5（`blocked_ips_snapshot` 保留为 pub API，降级属破坏性变更故不动）。

> 唯一的 lint 输出为项目既有的 manifest 警告（`src/main.rs` 同时属于 `pingap`/`pingwaf` 两个 bin target），与本次改动无关。

---

## 4. 已验证 vs 未验证

| 类别 | 状态 |
|---|---|
| **代码行为验证** | ✅ 已完成：单元测试（语义、等价性、重入、dirty 门控）+ clippy/lint 全绿 |
| **分配量削减的量化复测** | ⚠️ **未执行**：未重新构建 dhat 二进制做 A/B 复测。预期收益依据实现机制（有界堆、缓冲复用、dirty 门控）与静态分析推断 |
| **生产负载验证** | ⚠️ **未执行**：未在生产/压测环境验证高并发与大封禁表场景下的实际表现 |

**后续建议**：若需量化收益，复用 `profile-build.yml` 构建 dhat 版，对"封禁查找 fast path 零分配""心跳封禁分页 clone 数 ≤ limit""全量同步分配量"做 A/B 断言；大封禁表（B→100k）场景下验证心跳分配从约 30 万次降至约 1.2 万次。

---

## 5. 合规声明

本次实施仅修改 `pingwaf-agent` 两个源文件并新增测试，未改动 proto、依赖、配置；未执行 `git commit`/`git push`；所有测试与 lint 门禁真实执行并通过，未伪造结果。
