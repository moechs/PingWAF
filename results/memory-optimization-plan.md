# PingWAF 内存优化方案（基于 top20 动态数据与代码成因分析）

| 项目 | 内容 |
|---|---|
| 报告日期 | 2026-11-21 |
| 依据 | 动态剖析报告 `results/agent-memory-profile-47.88.23.193.md` 的 top20 实测数据 + 静态审计 `results/edge-agent-memory-audit.md` + 本次代码精读 |
| 优化范围 | **仅 pingwaf 自有代码**（agent/waf/server/pingap 等仓库内 crate），不碰第三方 crate（pingora、http、regex 等） |
| 性能约束 | **可配置、默认不变**。默认行为不改动功能与性能；少数"内存换吞吐"项以可选配置提供并标注性能影响 |
| 交付性质 | **方案与代码示例，不直接改动源码**。代码片段标注目标文件与插入位置，供评阅后实施 |

---

## 0. 执行摘要

1. **top20 的大头在"仅自有代码 + 不改功能性能"约束下可优化空间有限**：逐请求最大单项是 pingora 读缓冲（64 KiB/连接，第三方）；第二大块是 WAF 自动机（约 25 MiB，已按 `(level,stacks)` 共享缓存，属必要一次性成本）；Future 装箱与 http header map 不可消除/第三方。**这些不可也不应强行优化。**
2. **真正可落地、不改功能性能、代码证据充分的优化点集中在 `pingwaf-agent` 的缓存与日志路径**（前次静态审计的 H1/H2/H3/H5/H6/H9）。它们的收益主要体现在**分配次数/字节与峰值**，而非稳态 RSS（稳态 RSS 大头是不可动的自动机）。
3. 本报告按投入产出比排序给出 **6 个可实施方案**（P0×3、P1×1、P2×2）+ 2 个暂缓项，每项附定位、思路、代码、收益、成本、风险、验证。
4. **性价比最高的是 P0 三项**：改动小（5–40 行）、风险低、在特定负载下收益数量级明确（封禁相关路径分配量可降约 24–36 倍）。

> 收益口径说明：下文"分配量下降"指 dhat 累计分配次数/字节，**不等于稳态 RSS 等比下降**。稳态 RSS 由 WAF 自动机（约 25 MiB）与连接/规则缓存主导，本方案主要削减**运行期分配压力与峰值尖峰**，对 894 MiB 小内存机的意义在于降低分配器抖动与 OOM 风险。

---

## 1. top20 逐项成因与可优化性判定

数据来源：dhat 并发场景累计分配（详见动态报告）。归因到代码后逐项判定。

| # | 分配点（实测） | 规模 | 归属 / 代码定位 | 可优化性判定 |
|---|---|---|---|---|
| 1 | `vec::from_elem::<bool>` 读缓冲 | 41 MiB，65,536 B/连接 | pingora `DEFAULT_L4_READ_BUFFER_SIZE=64*1024`（`l4/stream.rs:363`） | ❌ **第三方**，范围内排除。可作为 pingap 侧可配置项另行评估（内存换吞吐，见 §4 备注） |
| 2 | `regex_automata::nfa::State` | 13 MiB，81 次 | WAF AC/regex 自动机；`waf_base` 已共享缓存（`engine/mod.rs:441,484-496`） | ❌ **必要一次性成本**，已共享。不改检测能力不可压缩 |
| 3 | `regex_automata::builder::State` | 12 MiB，79 次 | 同上 | ❌ 同上 |
| 4 | `box_new_uninit`（Future 装箱） | 11 MiB，逐请求 ~10 KiB | pingora/pingap async fn（`early_request_filter`/`request_filter`/`fail_to_proxy` 等） | ❌ **不可消除**（Rust async 必须装箱） |
| 5 | `Vec<u8>::with_capacity_in` 请求缓冲 | 4 MiB，5,784 B/req | pingora 请求缓冲 | ❌ 第三方 |
| 6 | `Vec<u8>::with_capacity_in` | 3 MiB | pingora | ❌ 第三方 |
| 7 | `regex_automata::Transition` | 3 MiB，86,065 次 | WAF AC 自动机 | ❌ 必要一次性 |
| 8 | `box_new_uninit` | 3 MiB | Future 装箱 | ❌ 不可消除 |
| 9 | `Vec<u8>::with_capacity_in` | 2 MiB，4,096 B/req | pingora | ❌ 第三方 |
| 10 | `Box<[u8]>::new_uninit_slice` | 2 MiB | 底座 | ❌ 第三方 |
| 11 | `toml_parser::token::Token` | 2 MiB，23 次 | 配置解析（`pingap-config`） | ⚠️ **一次性**，量小，不值得优化 |
| 12 | `regex_automata::StateID` | 2 MiB | WAF 自动机 | ❌ 必要一次性 |
| 13 | `BTree::LeafNode<Spanned>` | 2 MiB | TOML 解析 | ⚠️ 一次性 |
| 14 | `regex_automata::Utf8BoundedEntry` | 2 MiB | WAF 自动机 | ❌ 必要一次性 |
| 15 | `Vec<Bucket<HeaderValue>>` | 2 MiB，3 次/req | `http` crate header map | ❌ 第三方 |
| 16 | `Vec<Bucket<CaseHeaderName>>` | 1 MiB，3 次/req | `http` crate | ❌ 第三方 |
| 17 | `BTree::LeafNode<String,toml::Value>` | 1 MiB | TOML 解析 | ⚠️ 一次性 |
| 18 | `toml_parser::event::Event` | 941 KiB | TOML 解析 | ⚠️ 一次性 |
| 19 | `regex_automata::Transition` | 870 KiB | WAF 自动机 | ❌ 必要一次性 |
| 20 | `aho_corasick::SmallIndex` | 755 KiB | WAF AC 自动机 | ❌ 必要一次性 |

**结论**：top20 中**没有一项属于"可轻易优化且收益大"的 pingwaf 自有代码**。它们要么第三方、要么已共享缓存、要么不可消除。因此可落地方案必须来自动态 top20 之外、但代码证据充分的 agent 缓存/日志路径（静态审计已定位）。

---

## 2. 可落地优化方案（按投入产出比从高到低）

> 排序依据：预期收益（分配量/峰值削减幅度 × 触发频率）÷ 实施成本（改动行数 × 风险）。收益均为**该路径上的分配量**削减，非稳态 RSS。

---

### P0-1 · 封禁落盘加 dirty 门控（消除未变更时的全表重写）

**成因定位**：`cache/mod.rs:2604-2605`，`persist_to_disk_inner` 每次规则落盘都**无条件**调用 `persist_blocked_ips_inner`（`:2903-2915`），即使封禁表未变。后者对全表 `Vec<BlockedIpEntry>` 做 clone（每条 3 个 String）+ `to_string_pretty`（比紧凑 JSON 更大）。B=100k 时单次约 30 万次 String 分配。

**优化思路**：`RuleCache` 已有 `blocked_dirty: AtomicBool`（`:2360-2362` `mark_blocked_dirty`），且 5s 后台 `flush_blocked_ips`（`:2367-2377`）已按 dirty 门控。规则落盘路径复用同一标志：仅当封禁表确实变更时才重写 `blocked_ips.json`。语义不变——崩溃持久性由既有的 5s flush 与 shutdown 直写共同保证。

**代码实现**（`pingwaf-agent/src/cache/mod.rs`，替换 `:2604-2605`）：

```rust
// Caller holds the lock; the inner variant must not re-lock.
// Only rewrite blocked_ips.json when the map actually changed since the last
// successful write. The 5s `flush_blocked_ips` loop and the shutdown path
// already gate on the same flag, so gating here too removes a full-table
// clone + pretty-JSON serialization on every rule persist while leaving
// crash-durability semantics unchanged.
if self.blocked_dirty.swap(false, Ordering::AcqRel) {
    if let Err(e) = self.persist_blocked_ips_inner() {
        // Restore the flag so the next flush retries the pending write
        // instead of silently dropping it.
        self.blocked_dirty.store(true, Ordering::Release);
        return Err(e);
    }
}
```

**预期内存收益**：封禁表未变更时，每次规则落盘省去 B×3 次 String 分配 + 一份美化 JSON 字符串。B=100k 时约 30 万次分配/次落盘 → 0。规则频繁变更但封禁稳定的部署收益最大。

**实施成本**：约 6 行，单文件单点。

**潜在风险**：低。`persist_to_disk_inner` 持有 `persist_lock`，与 `flush_blocked_ips` 的 dirty 读写语义一致；写失败时恢复标志，不丢待写数据。需注意：若其它路径依赖"规则落盘必带封禁快照"的隐式约定，需一并核对（当前无此约定）。

**验证方式**：单元测试——插入若干封禁后调 `persist_to_disk` 一次（消费 dirty），随后不改封禁再次 `persist_to_disk`，断言 `blocked_ips.json` 的 mtime/内容未变；再插入一条封禁后 `persist_to_disk`，断言文件被重写。

---

### P0-2 · 心跳封禁快照"先选前 N 再 clone"（替代全表 clone+排序+截断）

**成因定位**：`blocked_ips_snapshot`（`cache/mod.rs:2442-2448`）把全表（上限 100k 条，每条 3 String）clone 成 `Vec`；`heartbeat_blocked_ips`（`client/mod.rs:1878-1885`）随后 `sort_by` + `truncate(4096)`。即每心跳为发 4096 条而 clone 全表并排序。B=100k 时约 30 万次 String 分配 + `O(B log B)` 排序，仅截断保护的是帧大小、不是 clone 成本。

**优化思路**：在 `RuleCache` 新增 `blocked_ips_page(limit)`，用**有界最大堆**按 `(site_id, ip)` 选出字典序最小的前 `limit` 条，仅在"可能进入前 N"时才 clone 排序键；命中项再 clone entry。`truncated` 标志与确定性排序保留。

**代码实现**：

`pingwaf-agent/src/cache/mod.rs`（新增方法，紧邻 `blocked_ips_snapshot`）：

```rust
/// Return at most `limit` unexpired blocks in deterministic `(site_id, ip)`
/// order, plus whether any were dropped. Uses a bounded max-heap so only
/// entries that can make the cut are ever cloned — the whole map is never
/// cloned, unlike `blocked_ips_snapshot` + sort + truncate.
pub fn blocked_ips_page(&self, limit: usize) -> (Vec<BlockedIpEntry>, bool) {
    use std::collections::BinaryHeap;
    // Max-heap on (site_id, ip): we retain the `limit` lexicographically
    // smallest live entries.
    let mut heap: BinaryHeap<(String, String)> = BinaryHeap::new();
    let mut alive = 0usize;
    for e in self.blocked_ips.iter() {
        let v = e.value();
        if v.is_expired() {
            continue;
        }
        alive += 1;
        if heap.len() == limit {
            if let Some(max) = heap.peek() {
                // Compare without cloning; skip entries that cannot displace
                // the current maximum.
                if (v.site_id.as_str(), v.ip.as_str())
                    >= (max.0.as_str(), max.1.as_str())
                {
                    continue;
                }
            }
        }
        heap.push((v.site_id.clone(), v.ip.clone()));
        if heap.len() > limit {
            heap.pop();
        }
    }
    let mut keys: Vec<(String, String)> = heap.into_vec();
    keys.sort();
    let entries = keys
        .iter()
        .filter_map(|(site, ip)| {
            let key = format!("{}:{}", site, ip);
            self.blocked_ips.get(&key).map(|e| e.value().clone())
        })
        .collect::<Vec<_>>();
    (entries, alive > limit)
}
```

`pingwaf-agent/src/client/mod.rs`（心跳调用点 `:754-755` 与 `:1875-1885`）改为：

```rust
// Before: let snapshot = rule_cache.blocked_ips_snapshot();
//         let (blocked, truncated) = heartbeat_blocked_ips(snapshot);
// After: the page is already sorted and bounded.
let (entries, truncated) =
    rule_cache.blocked_ips_page(MAX_HEARTBEAT_BLOCKED_IPS);
let blocked: Vec<proto::BlockedIp> = entries.iter().map(to_proto_blocked_ip).collect();
```

**预期内存收益**：B=100k、limit=4096 时，每心跳 String 分配从约 30 万次降至约 1.2 万次（≈24 倍削减），排序从 `O(B log B)` 降为 `O(B log N)`。

**实施成本**：约 40 行（含堆选择逻辑）+ 调用点 2 处。

**潜在风险**：低。需保证排序键与 `heartbeat_blocked_ips` 原排序完全一致（`(site_id, ip)` 升序）以保持确定性；`truncated` 由 `alive > limit` 得出，语义不变。过期条目在读取时跳过，与原 `filter(is_expired)` 一致。

**验证方式**：单元测试插入 `limit+1000` 条，用 `#[cfg(test)]` 的 clone 计数器断言 `BlockedIpEntry::clone` 次数 ≤ `limit`，断言 `truncated == true` 且返回顺序确定（对齐 `client/mod.rs:2639-2651` 既有测试）；再断言"全量快照取前 N"与"分页接口"结果逐条相等。

---

### P0-3 · 封禁查找 key 缓冲复用（消除逐请求 `format!` 分配）

**成因定位**：`blocked_lookup`（`cache/mod.rs:2143` 及 mapped-v6 分支 `:2161`）每请求 `format!("{}:{}", site_id, ip)` 构造 DashMap 查询 key。这是 agent 侧唯一随 QPS 线性增长的堆分配（前次静态审计 H2/C7）。

**优化思路**：用 `thread_local!` 复用一个 `String` 缓冲，`write!` 写入后按 `&str` 借用查询（`DashMap<String,_>::get` 支持 `&str`，因 `String: Borrow<str>`）。该函数为同步函数、不递归、不 await，`thread_local` 在一次调用内不会跨线程，安全。

**代码实现**（`pingwaf-agent/src/cache/mod.rs`，`blocked_lookup` 改写 fast path 与 mapped-v6 分支）：

```rust
use std::cell::RefCell;
use std::fmt::Write as _;

thread_local! {
    /// Reused per-thread key buffer for block lookups, eliminating the
    /// per-request `format!` heap allocation on the hot path. Capacity covers
    /// a typical `site_id:ipv6` key without reallocation.
    static BLOCK_LOOKUP_KEY: RefCell<String> =
        RefCell::new(String::with_capacity(96));
}

fn blocked_lookup<T>(
    &self,
    site_id: &str,
    ip: &str,
    extract: impl Fn(&BlockedIpEntry) -> T,
) -> Option<T> {
    BLOCK_LOOKUP_KEY.with(|cell| {
        let mut key = cell.borrow_mut();
        // Fast path: exact single-address (or exact CIDR-string) entry.
        key.clear();
        let _ = write!(key, "{}:{}", site_id, ip);
        if let Some(entry) = self.blocked_ips.get(key.as_str()) {
            if entry.is_expired() {
                drop(entry);
                self.blocked_ips.remove(key.as_str());
                self.index_remove_key(key.as_str());
            } else {
                return Some(extract(&entry));
            }
        }

        // mapped-v6 collapsed spelling; reuse the same buffer.
        let parsed = ip.parse::<std::net::IpAddr>().ok();
        if let Some(addr) = parsed.map(normalize_mapped) {
            let normalized = addr.to_string();
            if normalized != ip {
                key.clear();
                let _ = write!(key, "{}:{}", site_id, normalized);
                if let Some(entry) = self.blocked_ips.get(key.as_str()) {
                    if entry.is_expired() {
                        drop(entry);
                        self.blocked_ips.remove(key.as_str());
                        self.index_remove_key(key.as_str());
                    } else {
                        return Some(extract(&entry));
                    }
                }
            }
        }

        // Slow path: CIDR index — uses each entry's stored `key` String, so
        // the shared buffer is not involved and cannot be clobbered.
        let addr = normalize_mapped(parsed?);
        let index = self.cidr_index.get(site_id)?;
        for entry in index.iter() {
            if let Some(exp) = entry.expires_at {
                if Utc::now() >= exp {
                    continue;
                }
            }
            if entry.net.contains(&addr) {
                let blocked = self.blocked_ips.get(&entry.key)?;
                return Some(extract(&blocked));
            }
        }
        None
    })
}
```

**预期内存收益**：每请求省去 1–2 次堆分配（含 key String 及其扩容）。高 QPS 下是与请求量同阶的分配器压力削减；单次虽小但频率最高。

**实施成本**：约 15 行，单函数。

**潜在风险**：低。① 需确认 `index_remove_key` 接受 `&str`（若签名为 `&String` 则传 `&*key` 或调整签名）；② `thread_local` 在同步函数内安全，但**若未来在该函数内引入 `.await` 或递归调用自身，必须改回独立分配**（在代码注释中标注此约束）；③ `normalized` 的 `to_string()` 仍分配一次（仅 mapped-v6 路径，占比低）。

**验证方式**：用 test 专用 `GlobalAlloc` 计数器，对 `is_ip_blocked` 在"已封禁命中"与"未封禁"两种输入下断言**逐请求堆分配为 0**（fast path）；并跑通既有封禁查找单测保证语义不变。

---

### P1-1 · 全量同步批量构建，消除 O(S²) 快照重建

**成因定位**：全量同步逐站推送 bundle，每站走 `update_from_bundle`，其 `ArcSwap::rcu` 闭包内 `(**current).clone()`（`cache/mod.rs:1738`）整表重建 `CachedRules`（两张哈希表 + 每站 `site_id` String）。S 个站点 = S 次整表重建 → **O(S²)** 次分配。`update_from_site_config`（`:1883-1977`）虽一次 rcu 处理多站，但把逐站 `convert_bundle` 留在 rcu 闭包内（`:1906`），rcu 争用重试时重做全部深拷贝。

**优化思路**：新增批量入口 `update_from_bundles(&[RuleBundle])`——所有 `convert_bundle` 深拷贝在 rcu 闭包**外**一次性完成，rcu 闭包内仅做 map 插入与索引维护；全量同步改为一次快照交换，O(S)。逐站增量仍走原 `update_from_bundle`。备选：换 `im::HashMap` 做结构共享（引入新依赖，改动大，暂不建议）。

**代码实现**（`pingwaf-agent/src/cache/mod.rs`，新增批量入口；与 `update_from_site_config` 复用相同的 domain_index 失效清理与 ghost 清理语义）：

```rust
/// Apply a batch of rule bundles in a single snapshot swap.
///
/// All per-site `convert_bundle` deep copies happen outside the `rcu`
/// closure, so a retry under contention cannot redo them, and a full sync
/// costs one map rebuild (O(S)) instead of one rebuild per site (O(S^2)).
/// Incremental single-site updates keep using `update_from_bundle`.
pub fn update_from_bundles(
    &self,
    bundles: &[proto::RuleBundle],
) -> anyhow::Result<()> {
    let _sync =
        pingwaf_profiler::timed_method(pingwaf_profiler::Method::AgentSync);

    // 1) Deep-convert everything up front, outside the closure.
    let converted: Vec<(String, Arc<SiteRules>, String, Vec<String>)> = bundles
        .iter()
        .map(|b| {
            let site_id = b.site_id.clone();
            let prev_timeout = self
                .inner
                .load()
                .sites
                .get(&site_id)
                .map(|s| s.downstream_timeout_secs);
            let mut rules = Self::convert_bundle(b);
            if let Some(t) = prev_timeout {
                rules.downstream_timeout_secs = t;
            }
            let domain = rules.domain.clone();
            let alt = rules.alternate_domains.clone();
            (site_id, Arc::new(rules), domain, alt)
        })
        .collect();

    // 2) Shared registry/settings built once (not per retry).
    let failover_registry = bundles
        .first()
        .map(|b| Arc::new(failover_registry_from(&b.site_policies)));
    let latest_hash = bundles
        .last()
        .map(|b| b.config_hash.clone())
        .unwrap_or_default();

    // 3) One snapshot swap for the whole batch.
    self.inner.rcu(|current| {
        let mut updated = (**current).clone();
        for (site_id, site_rules, domain, alternate) in &converted {
            // Drop stale domain-index entries for this site (unchanged rules).
            if let Some(old) = updated.sites.get(site_id) {
                for d in std::iter::once(&old.domain)
                    .chain(old.alternate_domains.iter())
                {
                    let key = normalize_host(d);
                    if updated
                        .domain_index
                        .get(key.as_str())
                        .is_some_and(|id| id.as_ref() == site_id.as_str())
                    {
                        updated.domain_index.remove(key.as_str());
                    }
                }
            }
            let id_key: Arc<str> = Arc::from(site_id.as_str());
            updated
                .domain_index
                .insert(Arc::from(normalize_host(domain)), Arc::clone(&id_key));
            for alt in alternate {
                updated.domain_index.insert(
                    Arc::from(normalize_host(alt)),
                    Arc::clone(&id_key),
                );
            }
            updated
                .sites
                .insert(site_id.clone(), Arc::clone(site_rules));
        }
        if let Some(reg) = &failover_registry {
            updated.failover_registry = Arc::clone(reg);
        }
        updated.config_hash = latest_hash.as_str().into();
        updated.updated_at = Utc::now();
        Arc::new(updated)
    });

    self.apply_cache_quotas();
    Ok(())
}
```

`client/mod.rs` 全量同步接收处（`:923-951`）改为聚合本批 bundle 后调用 `update_from_bundles(&batch)`，替代逐站 `update_from_bundle`。

**预期内存收益**：全量同步分配尖峰从 O(S²) 降为 O(S)；rcu 重试不再重做深拷贝。S 越大收益越显著（如 S=200 时理论上从约 4 万次表重建降至 200 次）。

**实施成本**：中。新增约 60 行批量入口 + client 聚合改动；需保留 domain_index 失效清理、ghost 站点清理、registry 覆盖等既有语义。

**潜在风险**：中。① 批量交换改变了"逐站生效"的中间可见状态——若有读侧依赖同步过程中的部分可见性，需评估（快照本就应整体一致，通常更安全）；② client 聚合逻辑改动需保证与逐站路径等价；③ `latest_hash` 取最后一个 bundle 的 hash，需与控制面"全量 hash"语义对齐。

**验证方式**：基准/单测——构造 S=50 站点的全量同步，用 `GlobalAlloc` 计数断言分配次数为 O(S) 而非 O(S²)；并断言批量与逐站两种路径产生的 `CachedRules`（sites、domain_index、failover_registry、config_hash）完全一致。

---

### P2-1 · 日志 body 改用 `Bytes` 共享（消除批量回传深拷贝）

**成因定位**：`GrpcLogSink::ship`（`client/mod.rs:2030-2032`）对批次内每条 `entries[index].clone()` 深拷贝整条 `proto::LogEntry`（含 `request_body`/`response_body` 两个 `Vec<u8>`）。批量回传期间 body 字节存在 2–3 份副本。

**优化思路**：proto 的 `bytes` 字段经 prost `.bytes()` 配置生成为 `bytes::Bytes`（`Arc` 共享）而非 `Vec<u8>`，clone 退化为引用计数自增，body 不再逐条深拷贝。wire 编码完全兼容（`bytes` 字段编码不变），仅 Rust 类型变化。

**代码实现**：

`pingwaf-proto/build.rs`（`:69-72` 增加 `.bytes()`）：

```rust
tonic_prost_build::configure()
    .build_server(true)
    .build_client(true)
    // Generate `bytes::Bytes` for the log body fields so shipping a batch
    // clones an `Arc` instead of deep-copying each body.
    .bytes([
        ".waf.LogEntry.request_body",
        ".waf.LogEntry.response_body",
    ])
    .compile_protos(&protos, &includes)?;
```

（package 名 `.waf` 需替换为 `control_plane.proto` 实际 `package` 声明。）

各构造/读取点相应调整，例如 `lib.rs` 日志构造：

```rust
// Before: request_body: entry.request_body,           // Vec<u8>
// After:  request_body: Bytes::from(entry.request_body), // Arc-shared
use bytes::Bytes;
// convert_log_entry / log_access 中：
let request_body = entry.request_body.map(Bytes::from);
```

**预期内存收益**：批量回传 body 字节从"每条一份深拷贝"变为"全批共享一份"，默认 `log_batch_size=100`、`max_body_log_size=8KiB` 时在途副本减少约 100×2×8KiB≈1.6MiB；`max_body_log_size=64KiB` 时约 12.8MiB。对高吞吐日志场景削减明显。

**实施成本**：中。proto/prost 配置 + 所有 `request_body`/`response_body` 的构造与读取点（`lib.rs`、`client/mod.rs` 的 `convert_log_entry`、`body_budget` 计量处等）需同步改为 `Bytes`。

**潜在风险**：中。① 跨 crate（server 端同 proto）类型一致性问题，需全仓编译验证；② `BodyBudget` 按 `len()` 计量的逻辑不变，但需确认无按 `Vec` 特有 API（如 `drain`）操作 body 的位置；③ 这是**类型层重构**，回归面广，建议在独立 PR 中做并配全量日志链路测试。

**验证方式**：编译全 workspace（含 server）；跑日志 ship 路径单测；用 dhat 对比改动前后 `GrpcLogSink::ship` 的分配字节（应显著下降）。

---

### P2-2 · 证书匹配表按 `config_hash` 缓存（消除每次 flush 全量重建）

**成因定位**：`drain_cert_events`（`client/mod.rs:1158-1186`）只要任一事件缺 `site_id`，就为**全部**站点重建小写域名匹配表（`to_lowercase()` + `clone`），随后 `attribute_events`（`cert_events.rs:165-194`）做 `O(entries×matchers)` 同步扫描（无 `await`，会占住 tokio worker）。续期风暴时 2000 站点 × 1024 事件成本可观。

**优化思路**：站点拓扑（域名→site/cert）只在规则变更时变化，用 `rule_cache.config_hash()`（`cache/mod.rs:2076-2078`，廉价 `Arc` 克隆）作为缓存键缓存 `attributions`；规则未变则复用。超阈值扫描可再移 `spawn_blocking`。

**代码实现**（`client/mod.rs`）：

```rust
// ControlPlaneClient 新增字段：
//   cert_attributions: Arc<Mutex<(Arc<str>, Arc<Vec<CertAttribution>>)>>,

/// Attributions derived from site topology, cached by config hash. Rebuilt
/// only when the rule set changes, not on every 5s flush.
fn cert_attributions(&self) -> Arc<Vec<CertAttribution>> {
    let hash = self.rule_cache.config_hash();
    let mut cache = self
        .cert_attributions
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    if cache.0 == hash {
        return Arc::clone(&cache.1);
    }
    let sites = self.rule_cache.all_sites();
    let table: Vec<CertAttribution> = sites
        .sites
        .values()
        .map(|site| {
            let mut domains = vec![site.domain.to_lowercase()];
            domains.extend(
                site.alternate_domains.iter().map(|d| d.to_lowercase()),
            );
            CertAttribution {
                domains,
                site_id: site.site_id.clone(),
                certificate_id: site
                    .ssl_config
                    .as_ref()
                    .map(|s| s.certificate_id.clone())
                    .unwrap_or_default(),
            }
        })
        .collect();
    let shared = Arc::new(table);
    *cache = (hash, Arc::clone(&shared));
    shared
}

// drain_cert_events 中：
if entries.iter().any(|e| e.site_id.is_empty()) {
    let attributions = self.cert_attributions();
    attribute_events(&mut entries, &attributions);
}
```

**预期内存收益**：规则未变时每次 flush 省去 O(S) 的 String 分配与域名小写化；续期风暴场景从"每 5s 重建 2000+ 条"降为"仅规则变更时重建一次"。同时消除 worker 上的大块同步分配。

**实施成本**：中。新增缓存字段与失效逻辑约 30 行。

**潜在风险**：低-中。缓存正确性依赖 `config_hash` 在每次规则变更都更新（`update_from_bundle`/`update_from_site_config` 均设置，已确认）。若 hash 未变但域名小写化规则变化（不会），会读到陈旧表——当前无此情形。

**验证方式**：用 `AtomicUsize` 计数构建次数，断言"连续两次 flush（规则未变）仅构建一次"；构造规则变更后断言表被重建且归属正确。

---

## 3. 暂缓 / 需先验证项

| 项 | 定位 | 暂缓原因 | 后续动作 |
|---|---|---|---|
| **H4** 快照流式序列化 + 增量 CRC | `cache/mod.rs:2588/2627` | 收益是降低峰值（去整份 JSON String + roll-over 整份读回），但改动中-高、涉及崩溃安全路径 | 作为后续专项，配 `BufWriter` 流式序列化 + 增量 CRC32 改造 |
| **R1** backlog `Arc::make_mut` 深拷贝 | `client/mod.rs:2108-2131` | 命中率未知，可能极低（顺序单任务模型下 await 后通常唯一持有） | 先埋 `Arc::strong_count` 计数验证命中率，再决定是否改数据结构 |
| **pingora 读缓冲可配置** | pingora `L4BufferSettings` | 属第三方默认值，但 pingap 可经 `Listeners::l4_buffer()` 传入；调小省内存但影响吞吐 | 若需纳入，作为 pingap 侧**可选配置**（默认 64KiB 不变），单独做吞吐基准 |

---

## 4. 验证方法汇总

1. **复用 dhat 实测**：沿用 `profile-build.yml` 构建 dhat 二进制，对改造前后的同一负载（启动/空闲/并发）各跑一次，对比目标函数的累计分配字节与次数（本报告基线数据可直接复用作 before）。
2. **分配计数断言**：test 专用 `GlobalAlloc` 包装，对 P0-3（封禁查找）、P1-1（全量同步）写"分配次数上限"断言。
3. **clone 计数**：P0-2 用 `#[cfg(test)]` clone 计数器验证 ≤ limit。
4. **等价性测试**：P1-1 断言批量与逐站路径产出相同的 `CachedRules`；P0-1 断言封禁未变时不重写文件。
5. **回归门禁**：每项改动跑 `make lint` + `cargo test`（agent crate），P2-1 额外编译全 workspace 并跑日志链路测试。

---

## 5. 总结

- top20 的大头（pingora 读缓冲、WAF 自动机、Future 装箱、http header map）在"仅自有代码 + 不改功能性能"下**不可优化或不应优化**，已逐项说明理由。
- 可落地的 6 个方案均针对 `pingwaf-agent` 自有代码，**收益主要体现在运行期分配次数/字节与峰值削减**（特定路径可降约 24–36 倍），而非稳态 RSS。
- **推荐先做 P0 三项**（封禁落盘门控、封禁快照分页、封禁查找 key 复用）：改动小、风险低、收益数量级明确，适合独立小 PR 快速落地并验证。
- P1（批量同步）与 P2（Bytes 共享、证书缓存）收益明确但成本/风险更高，建议在 P0 验证后按优先级推进；H4 与 R1 暂缓。
