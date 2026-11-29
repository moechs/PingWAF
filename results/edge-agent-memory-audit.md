# PingWAF Edge Agent 内存架构专项审计报告

| 项目 | 内容 |
|---|---|
| 审计日期 | 2026-11-21 |
| 审计对象 | `pingwaf-agent` crate（edge / data-plane agent），`pingwaf-agent/src` 下全部 12 个 `.rs` + `Cargo.toml` |
| 审计方式 | 纯静态代码审计（未运行程序、未做堆采样、未修改任何文件） |
| 协作方式 | 多 Agent 并行只读调查：架构师（结构地图）、Bug 调查员（缓存/日志热点）、设计审查员（并发/辅助模块）；Tech Lead 交叉验证汇总 |
| 证据分级 | **已确认** = 代码可直接读到「逐请求构造 / 整表重建 / 全量序列化 / 全量克隆」的事实；**待验证疑点** = 取决于运行时规模、频率或时序，需动态数据确认 |

---

## 0. 结论摘要

1. **该模块的内存压力不由 QPS 主导，而由"实例数（站点 S / 域名 D / 封禁条目 B）+ 控制面推送节奏"主导。** 真正的逐请求分配只有两处（封禁查找 key、日志 header 表），且都很小；绝大部分开销来自"每隔 N 秒构建一整张表"或"每次配置变更重建整张目录"。
2. **最突出的分配热点是配置更新粒度**：`update_from_bundle` 的 `rcu` 闭包每次都整表克隆 `CachedRules`；一次全量同步推送 S 个站点 → 约 **O(S²)** 次小分配。这是三方独立调查一致命中的头号热点。
3. **唯一的真·逐请求分配**是封禁查找 `format!("{}:{}", site_id, ip)`，频率等于 QPS，无上限收敛。
4. **最大的单次块分配**来自自升级把整份二进制读进内存（远端驱动、无上限），以及规则快照的全量 JSON 序列化（单次驻留约 3× 快照大小）。
5. **团队已有正确的边界模式**（日志 2048+32MiB 双上限、心跳通道背压、probe 24 条、cert 1024 条）；问题集中在"把该模式漏用到同类字段/路径"：心跳帧两个字段无上限、升级响应体无上限、cert 事件无字节上限。
6. **没有发现内存泄漏**。不存在显式 `free` 路径，所有驻留对象靠 `Arc` 引用计数在快照替换后回收；风险是峰值叠加与 O(全局状态) 复制，而非持续增长。

> 说明：本模块内 `pingwaf-profiler` 明确标注 "atomics only, no allocator hook"（`Cargo.toml:20-21`），即 crate 内**没有分配器埋点**，本报告所有字节量级均为基于容器边界的推算，不是实测值。

---

## 1. 数据结构与分配路径总览

### 1.1 结构底图（按持有量排序）

| 结构 | 定位 | 容器 | 共享/生命周期 | 边界 |
|---|---|---|---|---|
| `CachedRules` | `cache/mod.rs:79-130` | `HashMap<String, Arc<SiteRules>>` + `HashMap<Arc<str>, Arc<str>>` + 4 个 `Arc<>` 字段 | 驻留 `ArcSwap`，不可变快照；字段内 `Arc` 二次共享 | **站点数/规则数无上限** |
| `SiteRules` | `cache/mod.rs:150-211` | 25 字段，8×`Vec` + 7×`Option<子结构>` | 每站一个 `Arc<SiteRules>`，被快照与热路径返回值共享 | 无上限（控制面决定）；含 PEM/robots/错误页大字符串 |
| `RuleCache` | `cache/mod.rs:1392-1440` | `ArcSwap<CachedRules>`(1394) + `DashMap<String,BlockedIpEntry>`(1396) + `DashMap<String,Vec<CidrEntry>>`(1400) + 3×Mutex + 3×Atomic | 自身 `Arc<RuleCache>`，与进程同寿 | 仅封禁表有 `MAX_BLOCKED_IP_ENTRIES=100000`(1381) |
| `LogEntry` | `client/mod.rs:28-75` | ~24×`String` + 3×`Vec` + 2×`HashMap` + 2×`Option<Vec<u8>>` | 值，move 进 `mpsc`(206，2048 槽) | body 受 `BodyBudget` 32MiB(13) 约束 |
| `LogBacklog` | `client/mod.rs:2080-2090` | `Arc<Vec<proto::LogEntry>>` + 2×u32 + bool | `Arc::make_mut` COW；ship 时 `Arc::clone` 传引用 | 条目 ≤ `log_batch_size`(默认 100) |
| `ProbeBuffer` | `probe/mod.rs:700-703` | `Mutex<VecDeque<HostSample>>` + `RwLock<HostAddresses>` | `Arc` 共享，探测线程写/心跳读 | **24 条硬上限**(22,718) |
| `CertEventBuffer` | `cert_events.rs:36-38` | `Mutex<VecDeque<proto::CertEventEntry>>` | `static OnceLock`(28) | **1024 条上限**(23)，但**无字节上限** |
| `AccessLogEntry` / `SecurityEvent` | `lib.rs:78-117` / `38-72` | ~25 / 16 个 `String` + `Vec` + `Option<Vec<u8>>` | 值类型，逐请求构造后拆解进 `LogEntry` | body 受 `max_body_log_size`(默认 8192) 控制 |

### 1.2 六条分配—释放链路

- **A 规则态**：`convert_bundle` 深拷贝(2920) → `Arc::new(SiteRules)`(1712) → `rcu{ 整表 clone(1738) → insert(1775) }` → `persist_after_update` 全量 `serde_json::to_string`(2588) → `write_atomic`。释放：旧快照最后一个 Guard/Arc 落地时引用计数归零，**无显式 free**。
- **B 动态封禁**：`block_ip`(2228) → key `format!`(2235) + 3×String(2242) + `entry.clone()`(2256) → 两份 DashMap 手工保持一致(2194-2225) → 落盘全表 clone + pretty JSON(2905-2913)。唯一有 100k 硬上限的写路径。
- **C 日志**：逐请求构造(lib.rs:297-394) → `send_log` 预算 CAS(273-294) → 队列 2048 → shipper dequeue + 释放预算(1024-1082) → `LogBacklog::push` COW(2109) → 逐条 clone 编码(2031) → `discard_front`(2123)。
- **D 心跳/指标（每 30s 瞬时分配，发完即释放）**：`/proc` 文本(heartbeat:301) → probe drain(725) → `blocked_ips_snapshot` 全表 clone(2442) → `cache_statuses` 逐站 3-4 String clone(1567) + `cert_status::snapshot` 整表 clone(1578) → 入通道(容量 4，715)。
- **E 证书事件**：`on_event` 缓冲(1024) → drain 改写 agent_id(59-71) → 为**全部**站点重建小写域名匹配表(client:1160-1183) → `O(entries×matchers)` 同步扫描(cert_events:188-194) → flush。
- **F 单例**：`ArcSwapOption<PingWafAgent>`(lib.rs:26)；`shutdown` 的 `store(None)`(450) 只减一个引用，**调用方仍持 Arc 时不会释放任何结构**。

### 1.3 关键范围校正（子代理实地核对结果）

- 心跳帧构造**不在** `heartbeat/mod.rs`，而在 `client/mod.rs:757-815`；`heartbeat/mod.rs` 只做指标采集。
- `lib.rs` **没有任务编排/没有 `tokio::spawn`**；编排在 `client/mod.rs:398-468 / 557-585 / 734-822`。`lib.rs` 只做 Arc 装配，逐请求分配仅 `combine_headers`。
- 编译后的正则**不在 agent 内存**：agent 只存模式 `String`，编译发生在消费方。

---

## 2. 已确认热点清单

> 分级：**P1** = 频率最高或规模最大；**P2** = 规模/频率受限的整表或批次操作；**P3** = 小对象或低频路径。
> "交叉验证"列标注独立命中的子代理：A=架构师、B=Bug 调查员、D=设计审查员。

### P1 — 头号热点

#### H1 · 规则更新在 `rcu` 内重建整张 `CachedRules`（全量同步呈 O(S²)）
- **定位**：`cache/mod.rs:1738`（`let mut updated = (**current).clone();`），同形 `:1884`；调用点 `client/mod.rs:894-899`（单站更新）、`:923-951`（全量）；注释 `cache/mod.rs:1368-1370` 明确"full sync pushes one bundle per site"。
- **触发/规模**：每次 bundle 推送重新分配两张哈希表 + 为每个 site 克隆 `site_id: String`（value 仅 `Arc` 自增，这点是对的）；rcu 争用重试会再付一遍（`:1725-1728`）。一次全量同步 = S 次闭包 → 约 O(S²+S·D) 次小分配。
- **成因**：COW 粒度是"整目录"而非"单站"；`:82-85` 只优化了"不深拷贝 SiteRules"，未优化表本身。
- **影响**：控制面全量推送期间持续分配尖峰 + 哈希重建 CPU；与心跳/日志任务共享分配器，抬高峰值 RSS。
- **交叉验证**：A（结构#1）、B（C1，判"高"）——两方独立确认。

#### H2 · 逐请求 `format!("{}:{}", site_id, ip)` 构造封禁查找 key
- **定位**：`cache/mod.rs:2143`；命中后 `:2113` 再 `entry.reason.clone()`；mapped-v6 分支 `:2161` 再 `format!`。调用来自 `is_ip_blocked`/`blocked_reason`（`:2103-2124`），插件每请求调用。
- **触发/规模**：**每请求 ≥1 次堆分配**，被封禁请求 +1；这是 agent 侧唯一随 QPS 线性增长的小对象分配，且不随配置收敛。
- **成因**：`DashMap<String, _>` 用拼接字符串做 key，不支持 `(&str,&str)` 双键借用。
- **影响**：高 QPS 下与请求量同阶的分配器压力；单次几十字节但频率最高。
- **交叉验证**：A（结构#5）、B（C7，判"高"）——两方独立确认。

### P2 — 整表 / 批次级热点

#### H3 · 心跳封禁表"先全表 clone + 全排序，再截断 4096"
- **定位**：`cache/mod.rs:2442-2448`（`blocked_ips_snapshot`：全表 clone 成 Vec）→ `client/mod.rs:754-755` → `:1878-1885`（`sort_by` + `truncate(4096)` + `to_proto_blocked_ip` 再 clone 字符串）。
- **触发/规模**：每心跳一次（默认 30s，最小 5s——`client/mod.rs:1824`）。B=100k 时约 **30 万次 String 分配 + O(B log B) 排序**，只为发送 4096 条；瞬时堆峰约 10MB/周期。
- **成因**：快照 API 返回 owned Vec，裁剪在消费者侧、发生在 clone 之后——4096 的上限保护的是帧大小，不是 clone 成本。
- **影响**：开启自动封禁且遭遇扫描/爆破的站点，每次心跳产生明显分配尖峰与 worker 占用。
- **交叉验证**：**A（结构#2）、B（C11）、D（QR-03）——三方独立确认，共识最强。**

#### H4 · 规则快照全量 JSON 序列化 + roll-over 整份读回
- **定位**：`cache/mod.rs:2588`（`serde_json::to_string(&**rules)`）、`:2627`（`std::fs::read(sites_path)` 整份读回）、`:2664`（整份写回 `.bak`）、`:2598`（CRC32 全量扫描，CPU）。
- **触发/规模**：`persist_after_update` 去抖 1s（`:2528-2545`），窗口外首个更新**同步**写整表；后台每 5s flush（`client/mod.rs:461-462`）。载荷含每站 PEM/robots body/错误页大字符串（`:1120-1121/244-248/1103`）。单次驻留 ≈ 活规则 R + JSON J + 旧文件 J ≈ **3× 快照大小**。
- **成因**：快照格式是"整目录单文件 JSON"，无分段/增量；`:2582` 的 Guard 持有跨 serialize + 两次 fsync。
- **影响**：全量同步期间的主要 RSS 峰值来源；`persist_lock` 内含 `sync_all()`（`persist.rs:64`）在 async 任务里同步阻塞 worker。
- **交叉验证**：A（链路A）、B（C5）——两方确认；`persist.rs` 自身 `write_atomic` 零拷贝，不是热点（A 覆盖度自检）。

#### H5 · 规则落盘顺带无条件全量重写 `blocked_ips.json`
- **定位**：`cache/mod.rs:2605` 无条件调 `persist_blocked_ips_inner`（`:2903-2915`：`Vec<BlockedIpEntry>` 全量 clone + `to_string_pretty`）。
- **触发/规模**：每次规则持久化（≤1/s）× B 条；B 上限 100k → 单次约 30 万次 String 复制 + 比紧凑格式更大的美化 JSON；与 `flush_blocked_ips`（5s，仅 dirty）叠加。
- **成因**：封禁表未变也随规则落盘重写。
- **交叉验证**：A（补充项）、B（C6）——两方确认。

#### H6 · 日志批量回传逐条 `clone()` 整条 `proto::LogEntry`
- **定位**：`client/mod.rs:2030-2032`（`range.map(|index| entries[index].clone())`）；注释 `:2027-2029` 说明是刻意逐条复制以避免提交前复制整批。
- **触发/规模**：每次 ship（满批 100 或 5s tick），每批 100 次深拷贝（每条再复制 2 个 HashMap + 2 个 body Vec）；在途批次因此有 2-3 份副本。字节量 ∝ L×M。
- **成因**：成本从"提交时"转移到"编码期"。
- **交叉验证**：A（结构#3 相关）、B（C9）——两方确认。

#### H7 · 自升级把整个二进制读进内存（远端驱动、无上限）
- **定位**：`upgrade.rs:119-126`（`.bytes().await?`）→ `:130` 写盘 → `:131` `verify_bytes`；`Manifest.size` 定义在 `:46`，**下载完成后才校验**。
- **触发/规模**：reqwest `Response::bytes()` 无上限缓冲，agent 侧未比对 `content_length()` 也未流式计数。分配量 = 单次整块 artifact 大小；对端误配或被诱导返回大 body 时可吃满内存。仅 `auto_upgrade=true` 部署触发（默认 false，`config/mod.rs:53-54`）。
- **成因**：**size 校验晚于全量缓冲**——这是本模块唯一的真正无界分配。
- **交叉验证**：A（覆盖度自检）、D（QR-02，判 Medium）——两方确认。

#### H8 · 心跳帧 `site_statuses` / `upstream_health` 无容量上限
- **定位**：`client/mod.rs:777`（`rule_cache.cache_statuses()`）、`:813`（`upstream_health`）；实现侧 `cache/mod.rs:1567-1637`（每站 `site_id`/`domain`/`ssl_status`/`certificate_id` 4 个 String clone）、`upstream_health.rs:29-43`（HashMap→Vec）。
- **触发/规模**：每心跳 × S（站点）+ 每上游及其后端 String。**帧大小无上限**：同一帧的 `blocked_ips` 有 `MAX_HEARTBEAT_BLOCKED_IPS=4096` + truncated（`client/mod.rs:122-125/1875-1885`），但这两个字段没有；agent 未设置 `max_encoding_message_size`。站点从 2k 增到 20k 时该字段约 3-6MB > tonic 4MiB 帧上限 → 心跳首帧失败、进入重连循环。
- **成因**："帧上限"策略只在 1 处实现，未覆盖同类字段。
- **交叉验证**：B（C12 仅从分配量判"低"）、D（QR-01 从帧击穿判"High"）——**两方从两个维度命中**：分配量级低，但大帧/无界风险高。报告中并列保留两个判断，不做单一降维。

#### H9 · 证书事件归属每次 flush 重建全量匹配表并在 worker 上同步扫描
- **定位**：`client/mod.rs:1158-1186`（只要任一事件缺 site_id 就为**所有**站点 `to_lowercase()` 域名 + 别名 + clone site_id/certificate_id）→ `cert_events.rs:173-182`（matchers Vec 扩容 + sort）→ `:188-194`（`O(entries×matchers)` 子串扫描，无 `await`）。触发 `client/mod.rs:1132-1138`，默认 5s。
- **触发/规模**：稳态零成本（空缓冲短路）；续期风暴时 2000 站点 × 1024 事件 = 约 400 万次 (entry,matcher) 扫描，占住一个 tokio worker 直到扫完，抖动心跳/日志 flush。
- **成因**：派生表每次 flush 从 `all_sites()` 重建，未与规则代际/`config_hash` 绑定；同步循环无法被打断。
- **交叉验证**：A（链路E）、B（C13 判"低"）、D（QR-05 判 Medium 含 worker 阻塞）——**三方命中**，严重度分歧源于"分配量"与"worker 占用"两个维度。

### P3 — 低频 / 小对象热点

| 编号 | 热点 | 定位 | 触发/规模 | 交叉验证 |
|---|---|---|---|---|
| H10 | 每 bundle 重建整份 failover registry（每域名一次 `normalize_host` 新 String） | `cache/mod.rs:1729-1734`/`419-431`，全量路径 `:1866-1868`；注释 `:1776-1779`"每包全量下发" | 每 bundle O(P)，全量 O(S·P)；P 通常远小于 S | B(C2 中) |
| H11 | 每次更新重建 domain→quota 表（两次全域名 String 分配 + 抢一次 Mutex） | `cache/mod.rs:1517/1537/1557`，调用 `:1809/1984` | 每 bundle ≈ 2·D 次，全量 O(S·D) | A(结构#1 附带)、B(C4 中) |
| H12 | 逐站点构造 `SiteStatus` 字符串 | `cache/mod.rs:1567-1637`，调用 `client/mod.rs:777` | 每心跳 × S；属"为心跳重建整表"形态 | B(C12 低)、D(QR-01 组成) |
| H13 | 逐请求日志构造 2 个 header HashMap + ~0.8KiB 结构体搬移 | `lib.rs:346-347` → `combine_headers:463-488`（`with_capacity` 已预分配） | 每请求 2 次小表分配；header ≤64 名，body ≤M×2 | A(1.1)、B(C8 中)、D(§1.3 确认不可省) |
| H14 | 每次容量淘汰克隆两遍 100k key + 全表排序 | `cache/mod.rs:2394-2399`/`2418-2423`，触发 `:2252-2253` | 每新增 10000 条封禁一次；另有 60s `cleanup_expired_blocks` | A(补充)、B(C14 低) |
| H15 | 每条日志/事件一次 `agent_id.to_string()` | `client/mod.rs:1222`；`cert_events.rs:59-71`（≤1024/flush） | 每条一次小 String；同批次冗余 | B(C10 低)、D(QR-09 低) |
| H16 | 指标批量每站点一个新 HashMap | `client/mod.rs:652-693`（`HashMap::from([(String, domain.clone())])`） | 每 `metrics_ship_interval`(30s) × S，量级远小于 H8 | D(QR-11 低) |
| H17 | 配置变更时整表扫描克隆封禁 key | `cache/mod.rs:2282-2298`（`clear_waf_auto_blocks`）、`:2313-2325`（`clear_site_blocks`） | 站点切 WAF 模式触发，O(B) | A(补充)、B(V6 低) |
| H18 | 动态封禁固定分配 + `info!` 日志 + 触发全量落盘 | `cache/mod.rs:2235/2242-2248/2256/2258` | 单次小，攻击流量可线性放大并驱动 H5 | B(C15 中)、R7(疑点) |

### 无显著分配的模块（已逐项排除）

- `body_budget.rs`：纯 CAS + 原子减（`:37-60`），**零分配**；仅为上限依据。
- `heartbeat/mod.rs` 采集侧：热路径 `record_request`/`record_connection` 纯原子（`:119-130`）；每次 collect 仅两个 `/proc` String。
- `probe/mod.rs`：缓冲区有界（24），`HostSample` 全标量，drain 单次精确分配；`/proc` 文本解析跑在**专用 std::thread**（`761-763`）而非 tokio worker，堆压力可忽略（QR-08 判 Low）。
- `config/mod.rs`：156 行仅 struct + Default + 默认值，无解析中间产物（解析在二进制侧）；`AgentConfig` 仅在启动期 clone 一次（`lib.rs:173`）。
- `persist.rs`：`write_atomic` 只写 `&[u8]`，不复制 payload。
- `cert_status.rs`：自身不持缓冲；分配发生在宿主回调（`snapshot()` 每心跳产一张新 map，见 R6）。

---

## 3. 待验证疑点清单

> 以下均需动态数据或运行时命中率才能定性，未包装成已确认热点。

| 编号 | 疑点 | 定位 | 风险 / 成立条件 | 需采集的数据 | 初判 | 交叉验证 |
|---|---|---|---|---|---|---|
| R1 | `LogBacklog::push` 的 `Arc::make_mut` 深拷贝整批 | `client/mod.rs:2108-2110`、`:2143` | 若下次 push 时请求流仍持有该 Arc，则**每 push 一条深拷贝整批含 body** → 单批 O(batch²)。顺序单任务模型下 await 后通常已唯一持有，故**当前无法断言** | ship 期间 `Arc::strong_count(&entries)` 最小/直方图；`make_mut` 触发计数；断连/高延迟场景命中率 | **中-高（若成立）／低（若罕见）** | A(#3)、B(V1)、D(QR-10)；**三方命中但严重度分歧最大** |
| R2 | `discard_front` 兜底整批复制命中率 | `client/mod.rs:2123-2131`（`get_mut` 失败 → `entries[count..].to_vec()`，注释自述"请求流仍持引用"） | 命中即整批剩余条目深拷贝（含 body） | 一次性加 fallback 命中计数；Rejected/断连后的批次行为 | 中 | B(V2)、D(QR-10) |
| R3 | 快照替换与序列化峰值叠加 | `cache/mod.rs:2582`（Guard 持到 `:2605`）与 `:1737-1803` rcu 换入新快照 | "旧快照 + 新快照 + JSON String" 同时驻留；不改变正确性，只抬峰值 | persist 耗时分布、`sites.json` 大小、同步期 update 到达率、RSS 峰值/J 比值 | 中 | B(V3)、A(链路A) |
| R4 | 日志 body 预算记账缺口 | `client/mod.rs:1078-1083`（dequeue 即 release、"批次不计费"）；`body_budget.rs:13`（32MiB 只覆盖队列） | 控制面不可达时 backlog + 在途副本不在预算内；实际上限 ≈ 32MiB + batch×2M。默认约 1.6MiB×2，64KiB 配置时约 12.8MiB×2 | 断连时长分布、`max_body_log_size` 实际配置、`held()` 与 RSS 对照 | 低-中 | B(V4)、D(§2 正面参照) |
| R5 | 旧快照的实际释放时机（谁 pin 整表） | `cache/mod.rs:2070-2072`（`all_sites()` 返回 `Arc<CachedRules>`）、`client/mod.rs:1161`、`cache/mod.rs:1568`（Guard 持到心跳组装完） | 请求路径只 pin 单个 `Arc<SiteRules>`（对的）；但整表 pin 与 rcu 交换重叠会延长旧快照寿命 | 整表 pin 与 rcu 交换重叠频率；`load()` 在争用下退化为 `load_full` 的次数 | 低 | B(V5)、A(链路F) |
| R6 | `cert_status` 快照接口强制全量复制 + 回调在锁内执行、中毒静默 | `cert_status.rs:23-24/43-49/33-37`；消费 `cache/mod.rs:1578` | 接口签名 `Fn()->HashMap` 迫使每心跳新建 S 个 key String；闭包在 read guard 内跑；中毒时返回空表且无日志（本 crate 其他 4 处都用 `into_inner`，唯此处例外） | 宿主快照实现是否扫锁；站点数扩大后每心跳 String 数；中毒事件 | 中 | D(QR-07)、A(1.5) |
| R7 | 封禁期 `info!` 日志风暴 | `cache/mod.rs:2258`（每封禁一条）、`:2299-2306` | 攻击流量下潜在日志风暴；成本取决于 tracing 输出端 | 线上封禁速率、subscriber 是否带文件/网络输出、每条 event 格式化分配量 | 中（仅攻击/误配场景） | B(V7)、H18 |
| R8 | legacy/损坏 metadata 时整份反序列化后丢弃 | `cache/mod.rs:2643-2655`（`from_slice::<CachedRules>` 构造整套含 PEM 的规则再丢弃） | 一次性迁移成本；只有 metadata 持续不可读时才每次 persist 都付 | 生产是否存在长期缺 stamp 的 metadata.json / 写入失败反复重试 | 低 | B(V8) |
| R9 | CPU 基线在 `std::sync::Mutex` 临界区内做阻塞文件 I/O | `heartbeat/mod.rs:263-268/255-258`，读 `/proc/stat`；`client/mod.rs:1295-1297` `metrics_snapshot()` | 若把只读采样接口挂到 Prometheus 抓取 → 多 worker 串行化 + async 内阻塞读文件。当前 `metrics_snapshot()` **无调用点**，非现网故障 | 是否被接入监控抓取；并发调用频率 | 低（未接线时无影响） | D(QR-06) |
| R10 | `ProbeBuffer` 容量（24 条）与消费节奏解耦 | `probe/mod.rs:22/715-722`；心跳间隔 `client/mod.rs:1824-1831`（仅下限 5s、**无上限**） | 心跳间隔调到 300s 或 probe 间隔调到 1s 时，样本静默丢弃且**无计数**——非分配热点，但属缓冲边界缺失 | 实际心跳/probe 间隔配置；drain 丢弃率 | 低（数据完整性 > 内存） | D(QR-04)、A(1.5) |

**裁决说明（两处跨子代理分歧）：**

1. **R1（backlog COW 深拷贝）**：Bug 调查员判"若成立为高"，设计审查员判"Low 且推测"。差异源于对命中率的不同假设。**本报告定为"中-高（若成立）/ 低（若罕见）"**，并列为最高验证优先级——因为只需埋一个 `Arc::strong_count` 计数即可在滚动重启场景确认，验证成本极低而潜在收益大。
2. **H8（心跳帧无上限）**：设计审查员判 High（4MiB 帧击穿 → 重连循环），Bug 调查员判 Low（分配量级小）。两者不矛盾——**"分配量"维度低，"大帧/无界"维度高**。H8 因而在"分配热点"清单中按 P2 排列，但其大块分配风险在验证优先级中单列。

---

## 4. 后续深入验证优先级建议

> 排序原则：先在**不改语义、低成本**的前提下确认或证伪高不确定性的疑点，再对已确认热点做放大效应量化；所有验证均为**只读观测或专用基准**，不改生产代码。

### 第一优先级（先做，成本低 / 不确定性高）

1. **R1 — backlog `Arc::make_mut` 命中率**：在 `client/mod.rs:2109` 临时加 `tracing::debug!(strong = Arc::strong_count(&self.entries))`，跑一次控制面滚动重启 + 高延迟场景，统计深拷贝触发率。若命中 → 批次成本平方级，立即升级为 P1 修复。
2. **H1 — 全量同步分配量量化**：用现有 `pingwaf-profiler` 的 `AgentSync` 计时（`cache/mod.rs:1696-1697` 已接入）在 S≥200 站点做一次 config reload，对照 RSS 与同步耗时；并写 `#[cfg(test)]` 分配计数断言（S=50 全量同步期望 O(S) 而非 O(S²)）。这是头号热点，优先量化以决定优化投入。
3. **H2 — 逐请求分配基准**：用 test 专用 `GlobalAlloc` 计数器对 `blocked_lookup` 写"零分配/每请求一次分配"断言，锁定当前基线并防止回归；同时统计 Cache 命中率，判断是否值得改双键索引。

### 第二优先级（放大效应与峰值风险）

4. **H3/H8 — 心跳帧放大验证**：拟合并编码一个 N 站点 `AgentHeartbeat`，打印 `hb.encoded_len()` 打表，找出 4MiB 帧上限的站点数拐点（预期 20k 量级）；在 100k 封禁规模下测心跳 tick 的 clone 次数（预期从 100k 降到 4096 后可验证优化收益）。
5. **H4/H5 — 持久化峰值对照**：在规则频繁变更 + B≥10k 场景记录 `persist_to_disk_inner` 耗时、RSS 峰值与 `sites.json` 大小的比值，验证"3× 快照驻留"推算；确认 `blocked_ips.json` 在封禁未变时是否仍被重写。
6. **R4 — body 预算缺口**：断连场景记录 `queued_bodies.held()` 与 RSS 对照，验证 32MiB/stage 文档在 `max_body_log_size=64KiB` 时是否被低估约 2.8×。

### 第三优先级（低频 / 条件触发）

7. **H7 — 升级响应体上限**：起本地 stub 返回 `Content-Length: 10MiB` 而 `manifest.size=1KiB`，验证是否在读完前拒绝并清理 `<exe>.new`；这是唯一的无界分配，建议在开启 auto_upgrade 的部署上优先确认。
8. **H9/R7 — 同步扫描与日志风暴**：构造 1000 站点 × 1024 事件用 `Instant` 计时 `attribute_events`；记录线上封禁速率与 tracing subscriber 输出端类型。
9. **R6/R9/R10/N — 接口形状类**：用 `ptr_eq` 断言 cert_status 快照是否每心跳新建 map；确认 `metrics_snapshot()` 是否被接入监控；核对 probe 与心跳间隔的实际配置组合。

### 建议的长期优化方向（仅方向，不在本次审计实施）

- **H1/H2/H10/H11**：把 COW 粒度下沉到单站（可局部更新的索引结构），failover registry 按内容哈希复用上一份 `Arc`；封禁查找改双键索引或 thread-local 复用 key 缓冲。
- **H3/H8**：抽 `bounded_page<T>(items, limit) -> (Vec<T>, bool)`（复用 `body_budget.rs` 形态），心跳三处字段统一分页并置 truncated。
- **H4/H5**：`blocked_ips.json` 仅在 dirty 时随规则落盘重写；快照考虑分站文件或 BufWriter + 增量 CRC，去掉整份 JSON String 与 roll-over 的整份读回。
- **H7**：先比 `Content-Length`，再 `bytes_stream()` 边下边写边算哈希，超限立即中止。
- **H9/R6**：attributions / cert 快照随规则代际构建一次并缓存；超过阈值的同步扫描改 `spawn_blocking`。

---

## 5. 附录：文件覆盖索引

| 文件 | 主要结论 |
|---|---|
| `lib.rs` | 单例 `ArcSwapOption`(26)；载荷结构(38/78)；逐请求 `combine_headers`(346-347/463-488)；无任务编排 |
| `cache/mod.rs` | 最大占用方：`CachedRules` 快照(79-130)、`RuleCache`(1392-1440)、rcu 整表重建(1738)、封禁查找 format!(2143)、快照 clone(2442)、全量序列化(2588)、封禁落盘(2905) |
| `cache/persist.rs` | `write_atomic` 零拷贝(40-99)；`CacheHealth.reason` 限长只在读出侧(257-270) |
| `client/mod.rs` | `LogEntry`(28-75)、队列双上限(206+13)、心跳帧无上限(777/813)、心跳封禁裁剪(1875-1885)、逐条 clone(2031)、backlog COW(2108-2131)、证书匹配表重建(1160-1186) |
| `config/mod.rs` | 固定大小配置；`AgentConfig` 启动期 clone 一次；`resolved_agent_id()` 空值时每次 mint UUID(149-155) |
| `heartbeat/mod.rs` | 采集侧零显著分配；锁内 I/O(R9)；macOS fork `top`/`vm_stat`(Linux 不走) |
| `probe/mod.rs` | 24 条有界缓冲；`HostSample` 全标量；专用 std::thread 做 /proc 解析与 `df` fork；缓冲节奏解耦(R10) |
| `body_budget.rs` | 唯一显式字节预算 32MiB(13)；纯 CAS 零分配；记账缺口(R4) |
| `cert_events.rs` | 1024 条缓冲无字节上限(23)；`record_debug` 产生任意长 message(220-224)；同步扫描(188-194) |
| `cert_status.rs` | 无驻留容器；快照接口全量复制 + 中毒静默(R6) |
| `upgrade.rs` | 唯一整文件进内存点 `bytes()`(119-126)；size 事后校验(H7) |
| `upstream_health.rs` | `OnceLock` 单次注入；每次心跳 HashMap→Vec 无上限(29-43) |
| `Cargo.toml` | `serde/rc`(33-35) 是快照形态前提；`pingwaf-profiler` 无分配器埋点(20-21) |

**合规声明**：本次审计全程只读——未修改任何源文件/配置/文档，未运行编译、测试或构建，未执行任何 git 写操作。所有结论标注 `文件:行号`；涉及规模、时序、命中率的均归入"待验证疑点"，未做根因断言。
