# 共享 IP 数据紧凑结构优化评估（IP Group / CIDR / 封禁容器）

| 项目 | 内容 |
|---|---|
| 报告日期 | 2026-11-21 |
| 触发 | 定期设计巡检（累积性设计债），非单次变更门禁 |
| 审阅对象 | `main` @ `ddc08901`（v0.32.35），只读精读 |
| 交付性质 | **评估与方案，不修改任何源码 / 迁移 / 配置**；测量工程建在 `/tmp/ipbench`，未进仓库 |
| 自审声明 | 本报告对应的实现代码我未参与，无自审冲突 |
| 字段规范 | 记录字段与定级按 `docs/quality-patrol.md` §5 / §5.1（**设计**列） |

---

## 0. 结论摘要

1. **最贵的一项不是"匹配算法"，而是"同一个组被复制 S 份"**。一个 IP Group 在控制面被展开成扁平
   `Vec<String>` 写进**每个站点**的 bundle（`grpc/config.rs:1821-1825`）；100 个站点 × 1000 条范围的组
   约 5.8 MB 常驻。组身份（`group_id`）在链路上完全丢失，agent 无法去重。
2. **匹配算法只在大组才痛，但痛得很陡**：随 N 线性，实测 miss 路径 `N=22` 80 ns、`N=145` 221 ns、
   `N=1000` 1.32 µs、`N=10000` 12.96 µs / 次请求；换成排序区间二分后落在 2.5–7.4 ns（§2.4）。
   内置快照（Google 145 / Cloudflare 22 / Yandex 16）**不算大**，所以这项收益取决于运营方自建订阅组。
3. **一处 1 行改动有 14 倍收益**：封禁 CIDR 慢路径在循环内逐条取 `Utc::now()`，`K=1024` 时
   20.6 µs → 1.47 µs（**−93%**），而这条路径**每请求**都跑（DR-01）。
4. **一处已证实的功能缺口包着设计缺口**：服务端只校验 `'/'` 前缀部分，`10.0.0.0/33` 能过 API 落库，
   agent 侧 `IpRules::new` 静默丢弃 → 封禁组静默不生效（fail-open）。根因是"同一份输入、
   多套无效条目策略"（DR-02 / DR-06）。
5. **不适用**：RoaringBitmap（任意 CIDR 前缀匹配无法位图化）、每节点 `Vec` 的朴素 trie、Bloom 前置过滤
   （排序区间已更便宜，且允许列表不能有假阳性）。详见 §4。

### 排序（投入产出比从高到低）

| # | 项 | 类型 | 级别 | 预期收益 | 成本 | 风险 |
|---|---|---|---|---|---|---|
| DR-01 | 封禁 CIDR 慢路径的循环内时钟 | 设计 | High | 该路径 −93%（实测） | 1 行 | 极低 |
| DR-02 | `/33`、`/129` 等前缀非法值静默失效 | 功能 | High | 关闭一个 fail-open | ~15 行 + 测试 | 低 |
| DR-03 | 编译结果按内容哈希共享 `Arc` | 设计 | High | 常驻 −(S−1)×组大小；解析 CPU 同量级 | ~60 行 | 低 |
| DR-04 | 线性 CIDR 扫描 → 排序区间二分 | 设计 | High | 最坏 12.96 µs → 4.1 ns（@10k） | ~70 行（单文件，无新依赖） | 低 |
| DR-05 | 组身份上行 + 共享段（协议变更） | 设计 | Blocker(设计) | 线缆/内存/落盘 S×N → N | 高（proto + 版本协商 + 6 处构建点） | 中 |
| DR-06 | 统一 7 处"字符串→CIDR 容器" | 设计 | High | 消除策略漂移 | 中 | 低 |
| DR-07 | 封禁容器字符串 interning | 设计 | Medium | 上限 10 万条时约 −5~9 MB | 中（~80 行） | 低 |
| DR-08 | 两份 `validate_ip_ranges` 且 O(n²) | 设计 | Low | 1 万条写入约 1 s → 近 0 | ~10 行 | 低 |

> DR-05 定级为 **Blocker（设计列）** 的依据是 §5.1 "使当前缺陷类在下一次改动中必然重现的形状"：
> 组身份丢失 + 5 处各自展开，任何"组语义"的下一次扩展都要改 5 个函数（§3 DR-05 反向例证）。
> 它不是线上故障，不要按功能列理解。

---

## 1. 范围与方法

### 1.1 审阅范围（实际精读的文件）

| 层 | 文件 | 关注点 |
|---|---|---|
| 控制面模型 | `pingwaf-server/src/models/ip_groups.rs:11-36` | `ip_ranges: Vec<String>`，无归一化/去重约束 |
| 控制面构建 | `grpc/config.rs:1013-1026, 1204-1240, 1557-1573, 2049-2063, 1821-1825, 1869, 2109-2135` | 5 处展开点、bundle 指纹 |
| 控制面写入 | `api/ip_groups.rs:137-160`、`api/ip_rules.rs:158-192`、`subscription.rs:255-265` | 校验口径 |
| 协议 | `pingwaf-proto/proto/control_plane.proto:334-346, 798-809, 1060-1074` | `repeated string ip_ranges`，无组 id |
| agent 缓存 | `pingwaf-agent/src/cache/mod.rs:678, 1296-1301, 1319-1333, 2136-2262, 2265-2300, 3224-3265` | `Vec<String>` 驻留、封禁容器、CIDR 索引 |
| 运行时容器 | `pingap-util/src/ip.rs:22-101`、`pingap-plugin/src/waf.rs:887-1021, 1160-1214, 1244-1248`、`pingap-core/src/http_header.rs:393-421, 566-621`、`pingap-location/src/location.rs:411-421`、`pingwaf-waf/src/rules/expression.rs:184-193, 586-598, 850-865` | 7 处独立匹配容器 |
| 既有报告 | `results/edge-agent-memory-audit.md`、`results/memory-optimization-plan.md`、`results/p0-memory-optimization.md` | 已覆盖项见 §1.3 |

### 1.2 方法

1. **静态精读**：按"一个 IP 段字符串从库行到匹配函数"的完整链路逐跳读，不抽样。
2. **独立基准**：把 `IpRules` 的线性扫描逻辑原样复制到 `/tmp/ipbench`（一次性 cargo 工程，依赖
   `ipnet = 2.12.2` / `ahash 0.8` / `chrono 0.4`，取自本机 registry 缓存），与"排序区间二分"、
   "前缀长度分桶"两种实现对拍。**仓库内文件零改动**；`size_of` 与 ns/op 均为真机实测
   （macOS aarch64，release）。复现命令见 §6。
3. **交叉核对**：与既有三份报告去重，只保留未覆盖或覆盖不足的部分（§1.3）。

### 1.3 与既有报告的分工

| 既有结论 | 本报告处理 |
|---|---|
| `memory-optimization-plan.md` P0-3：`blocked_lookup` 的 `thread_local` key 缓冲 | **已落地**（现行 `cache/mod.rs:2142-2166`），不重提 |
| `edge-agent-memory-audit.md` H2/H5：`blocked_ips_snapshot` 全表 clone、`blocked_ips.json` 无条件重写 | **已落地**（`blocked_ips_page` + `blocked_dirty` 门控），不重提 |
| `edge-agent-memory-audit.md` 记录 `DashMap<String,Vec<CidrEntry>>` 存在但未评估 | 本报告 DR-01 / DR-07 补上 |
| 三份报告均未涉及 IP Group 展开放大、`IpRules` 重复构造、CIDR 匹配复杂度 | 本报告主体 |

**已证实 / 推测 标注**：带"实测"者为本地真机测量；带"（推测）"者为静态推理并附验证方法。

---

## 2. 现状与问题

### 2.1 一个 IP Group 走完全程要展开 5 次、复制 S 份

```
ip_groups.ip_ranges (Text[])                     1 份
  ├─ routes_to_proto            config.rs:1013-1026   → RouteConfig.ip_ranges
  ├─ ip_access_rule_to_proto    config.rs:1204-1213   → IpAccessRule.ip_ranges（规则引用组）
  ├─ ip_group_to_proto          config.rs:1228-1239   → IpAccessRule.ip_ranges（全局/关联组）
  ├─ load_verified_bot_ranges   config.rs:1557-1573   → BotProtectionConfig.verified_bot_ranges
  └─ merge_trusted_proxy_ranges config.rs:2049-2063   → Site.trusted_proxy_ranges
        ↓ 逐站点克隆（config.rs:2111-2135）
SiteConfig.sites[S].rules.ip_access_rules[i].ip_ranges   S 份（gRPC 线缆）
        ↓ agent
SiteRules.ip_access_rules[i].ip_ranges: Vec<String>      S 份（常驻 + 落盘 sites.json）
        ↓ pingap-plugin/waf.rs:993 IpRules::new
IpRule.ranges: IpRules { Vec<IpNet>, AHashSet }          S 份（常驻，另一套表示）
```

五个展开点都是 `row.ip_ranges.clone()` 一类，**没有任何一处保留 `group_id`**。
`load_ip_groups`（`config.rs:362-382`）的语义是"所有 `is_global` 组 + 本组关联组"，因此一个全局组
天然出现在**每个**站点的 bundle 里。

### 2.2 七个"字符串 → 匹配容器"的独立实现

| # | 位置 | 容器 | 无效条目策略 | 裸 IP 的处理 | 构造点 |
|---|---|---|---|---|---|
| 1 | `pingap-util/src/ip.rs:22-27` `IpRules` | `Vec<IpNet>` + `AHashSet<IpAddr>` | `new` 丢弃 / `try_new` 报错 | 进哈希集 | 4 |
| 2 | `pingap-core/src/http_header.rs:395-421` `TrustedProxies` | `Vec<IpNet>` + `AHashSet<IpAddr>` | 丢弃（注释说明为 fail-closed） | 进哈希集 | 1 |
| 3 | `pingap-core/src/http_header.rs:576-621` `ProxyTrust` | `Vec<IpNet>` | 丢弃 | `IpNet::from` → /32 | 1 |
| 4 | `pingap-location/src/location.rs:415-421` | `Vec<IpNet>` | 报错 | `IpNet::from` → /32 | 1 |
| 5 | `pingap-plugin/src/waf.rs:1202-1211` `BotPolicy` | `Vec<IpNet>` | 丢弃 | `IpNet::from` → /32 | 1 |
| 6 | `pingwaf-waf/src/rules/expression.rs:190` `CidrSet` | `Vec<IpNet>` | 解析失败即规则错误 | 单值 → 单元素集 | 引擎内 |
| 7 | `pingwaf-agent/src/cache/mod.rs:1296-1301` `CidrEntry` | `Vec<CidrEntry>` | `parse_entry_net` **归一后拒绝** | 不进索引（主表精确键） | 封禁查询 |

`IpRules` 的 4 个构造点：`ip_restriction.rs:67`（`try_new`）、`waf.rs:993`（**`new`**）、
`cache.rs:697`（`try_new`）、`combined_auth.rs:110`（`try_new`）。

**这是一份策略、七份实现**（§4.4 第 2 条）。已漂移出的三处差异：

1. **无效条目**：报错（3 处）/ 静默丢弃（3 处）/ 归一（1 处）。
2. **裸 IP**：进 `AHashSet`（IpRules、TrustedProxies）vs 转 /32 网段（ProxyTrust、Location、BotPolicy）。
   功能等价，但同一份配置在两种容器里内存形状不同，也让"去重"无法跨容器复用。
3. **IPv4-mapped IPv6 CIDR**：只有封禁容器做了归一（`cache/mod.rs:1319-1333` `parse_entry_net`），
   `IpRules` 完全不归一。实测 `IpNet::from_str("::ffff:10.0.0.0/120").contains(10.0.0.9) == false`（§6），
   而客户端地址在 `http_header.rs:522 canonical_ip` 处被折成 v4 ——
   **写进 IP Group 的 `::ffff:x.x.x.x/n` 永远匹配不到任何客户端**（DR-06 的功能侧证据）。

### 2.3 封禁容器：两套键，一条每请求都跑的慢路径

```
blocked_ips: DashMap<String, BlockedIpEntry>       // key = "site_id:ip"
  BlockedIpEntry { ip: String, site_id: String, reason: String, blocked_at, expires_at }
cidr_index: DashMap<String, Vec<CidrEntry>>        // key = site_id（owned String）
  CidrEntry { key: String /* 完整 "site:ip" 键的副本 */, net: IpNet, expires_at }
```

`blocked_lookup_with_key`（`cache/mod.rs:2168-2226`）先查精确键（O(1)），miss 后扫本站 CIDR 索引：
`cache/mod.rs:2214-2224` 的循环**每一条目**都取一次 `Utc::now()`；该函数由
`pingap-plugin/src/waf.rs:4992-4993` 在**每个请求**上调用（拒绝事件路径 `:4062` 再调一次）。

### 2.4 关键量化事实（真机实测）

**容器与元素尺寸**（`size_of`）：

| 类型 | 字节 | 说明 |
|---|---|---|
| `IpNet` | **18** | enum tag 1 + `Ipv6Net` 17 |
| `IpAddr` | 17 | |
| `String` | 24 | 堆另计（按分配器对齐，如 13 字节串占 16） |
| `AHashSet<IpAddr>` | 64 | 空集合不分配堆 |
| `Vec<IpNet>` | 24 | 头 |

**线性扫描 vs 排序区间二分 vs 前缀长度分桶**（ns/op，N = 网段数）：

| N | 线性 hit(首个) | 线性 hit(末个) | 线性 **miss** | 排序区间 hit | 排序区间 **miss** | 分桶 miss |
|---|---|---|---|---|---|---|
| 22（Cloudflare 级） | 6.3 | 69.9 | **80.0** | 3.9 | **3.8** | 13.5 |
| 145（Google 级） | 4.5 | 299.5 | **220.7** | 3.6 | **2.5** | 11.1 |
| 1000 | 2.1 | 1309.5 | **1320.4** | 2.9 | **3.3** | 8.0 |
| 10000 | 2.2 | 12512.4 | **12955.8** | 4.1 | **7.4** | 9.6 |

构建成本（三者都从字符串开始，含解析）：`N=22` 解析 27 µs / 加排序建索引 28 µs；
`N=10000` 解析 116 µs / 加排序 137 µs —— **排序几乎没有额外成本**（+18%），
却把 miss 路径从 12.96 µs 压到 7.4 ns。

> 注意"线性 hit(首个)"看起来很快（2.1 ns），那是因为第一个网段就命中；攻击/正常流量里
> **miss 才是常态**，所以真实成本看 miss 列。

**封禁 CIDR 慢路径的时钟成本**（K = 本站点 CIDR 条目数）：

| K | 逐条 `Utc::now()` | 提到循环外 | 差值 |
|---|---|---|---|
| 16 | 477 ns | 43 ns | −91% |
| 128 | 2 776 ns | 194 ns | −93% |
| 1024 | 20 585 ns | 1 474 ns | −93% |
| 8192 | 169 061 ns | 11 772 ns | −93% |

单次 `Utc::now()` 实测 **40.5 ns**（100 万次均值）。

**内置快照的冗余度**（`subscription.rs:330+`，用 python `ipaddress.collapse_addresses` 核对）：

| 组 | 原始 | v4 / v6 | 可被超网吸收 | 结论 |
|---|---|---|---|---|
| Google | 145 | 130 / 15 | **0** | 已是极小集 |
| Yandex | 16 | 15 / 1 | **0** | 已是极小集 |
| Cloudflare | 22 | 15 / 7 | **0** | 已是极小集 |

→ **"做超网合并能省多少"在内置组上收益为 0**，不列为优化项（只在运营方手工/订阅列表含嵌套时才有价值，
无法静态测量）。这条负面结论决定了 DR-04 的论证方式：收益来自"miss 是常态"，
而不是"条目太多可以合并"。

**每站点的常驻放大**（估算，公式透明）：一个 1000 条范围的组，每站点
`Vec<String>` ≈ 24 + 1000×24 + 1000×16 = **40.0 KB**，`IpRules` ≈ 24 + 1000×18 + 64 = **18.1 KB**，
合计 ≈ **58 KB/站点**；S=100 时 ≈ **5.8 MB**。1 万条范围时 ≈ **580 KB/站点**，S=100 时 ≈ **58 MB**。
线缆侧每条范围 tag+len+CIDR ≈ 16 B：1 万条 ≈ 160 KB/站点，S=100 ≈ **16 MB 落在同一条 `SiteConfig`
消息里**，超过 tonic 客户端默认 4 MiB 接收上限（**（推测）**，验证方式见 DR-05）。

---

## 3. 可优化项（按投入产出比排序）

> 每项按 `docs/quality-patrol.md` §5 字段记录。`location` 额外标注受影响的调用点数量；
> 设计缺陷的 `trigger` 一律给**反向例证**（下一次改动的具体走错路径）。

### DR-01 · 封禁 CIDR 慢路径在循环内逐条取当前时间

| 字段 | 内容 |
|---|---|
| `id` / `type` / `severity` | DR-2026-11-21-01 / 设计 / **High** |
| `title` | 每请求一次的封禁查询在 CIDR 索引循环里逐条调用 `Utc::now()`，条目数线性放大 40 ns/条 |
| `location` | `pingwaf-agent/src/cache/mod.rs:2214-2224`（时钟在 `:2215-2218`）；**调用点 2**：`pingap-plugin/src/waf.rs:4992-4993`（每请求）、`:4062`（拒绝事件时再调一次） |
| `trigger`（反向例证） | 下一次有人给 `CidrEntry` 加一个"命中即刷新 `last_hit`"的字段，会照抄这个循环体、再取一次 `now()`；或者把索引从 `Vec` 换成有序结构后忘记时钟仍在循环内——两种改法都不会有编译错误，慢路径继续按"条目数 × 40 ns"计费。 |
| `observed` | `K=1024` 时单次查询 20.6 µs，其中约 93% 是 1024 次 `Utc::now()`。 |
| `expected` | 同一次查询内"当前时间"是常量，取一次即可；过期判定只需一次比较。 |
| `evidence` | `/tmp/ipbench` 实测表（§2.4）：K=16/128/1024/8192 四档一致 −91%~−93%；单次 `Utc::now()` 40.5 ns。 |
| `fix suggestion` | 在 `blocked_lookup_with_key` 入口 `let now = Utc::now();`，循环内用 `now >= exp`。语义差异仅在"扫描期间刚好过期"的条目，属可接受的单调性偏移（与 `is_expired()` 的既有语义一致）。测试形态：新增 `cidr_slow_path_takes_clock_once`——注入 `K=1000` 条未过期 CIDR + 1 条过期 CIDR，断言查询结果不变，并用 `#[cfg(test)]` 计数器（或 `criterion`）断言时钟只取一次；现有 `blocked_lookup_semantics_and_reentrancy`（`:3982-4008`）保证行为不回归。 |
| `blast radius` | 仅在"本站点存在至少一条 CIDR 形态封禁"时触发（WAF 自动封禁是单 IP，不进索引；控制面 `BlockIp` 命令支持 CIDR）。触发时是全部经过本站的请求。 |
| `acceptance` | `cargo bench -p pingwaf-agent` 或单测计数证明每查询一次 `Utc::now()`；`cargo test -p pingwaf-agent` 全绿。 |

### DR-02 · `10.0.0.0/33` 通过 API 校验后静默不生效（fail-open）

| 字段 | 内容 |
|---|---|
| `id` / `type` / `severity` | DR-2026-11-21-02 / **功能** / **High**（建议交叉链接 `pingwaf-reviewer` 作为合并门禁项，不重复另开记录） |
| `title` | IP 段校验只解析 `'/'` 之前的部分，前缀长度非法的条目落库成功但数据面静默丢弃 |
| `location` | 校验侧 3 处：`pingwaf-server/src/api/ip_groups.rs:149-154`、`api/ip_rules.rs:176-181`、`subscription.rs:260-263`；丢弃侧：`pingap-plugin/src/waf.rs:993`（`IpRules::new`）、`:1205-1211`（`BotPolicy`）、`pingap-core/src/http_header.rs:603-611`（`ProxyTrust`） |
| `trigger`（最小复现） | `POST /api/v1/ip-groups` body `{"name":"blk","ip_ranges":["10.0.0.0/33"],"action":"block"}` → 201 Created（`base = "10.0.0.0"` 能解析）。随后 `GET /api/v1/ip-groups/:id` 显示该段；agent 收到后 `IpNet::from_str("10.0.0.0/33")` 与 `IpAddr::from_str` 双双失败 → 被 `IpRules::new` 丢弃 → 该组匹配不到任何客户端。**封禁组静默不封禁**。 |
| `observed` | 控制面与数据面对同一份配置得出相反结论（控制面认为规则存在，数据面认为它不存在）。 |
| `expected` | 写入即拒绝，错误消息点名对象与修法（对齐 `capabilities.rs` 的"点名 agent/版本/最小值"风格）。 |
| `evidence` | `/tmp/ipbench` 解析矩阵（§6）：`/33`、`/129`、`/abc`、`/-1`、`/8#x` 全部 `IpNet`/`IpAddr` 双失败；服务端校验仅 `base.parse::<IpAddr>()`。 |
| `fix suggestion` | 最小改法：三处校验把 `base.parse::<IpAddr>()` 换成"整条必须能被 `IpNet::from_str` 或 `IpAddr::from_str` 解析"，即复用 `pingap_util::IpRules::try_new(&[..])` 做一次性校验（它已经在错误消息里列出全部非法条目）。同时把 `waf.rs:993` 的 `IpRules::new` 换成 `try_new` + `warn!`（带 `site_id`/`rule_id`），让"落库了但数据面不认"至少可见。测试形态：`ip_groups::tests::rejects_invalid_prefix_len`（`/33`、`/129`、`/abc` 三种 → 400，且消息含该值）；`subscription::tests::drops_or_reports_bad_prefix`；agent 侧 `waf::tests::invalid_range_is_logged_not_silent`。 |
| `blast radius` | 所有手工填写或订阅来源含非法前缀的 IP Group / IP 规则；尤其"封禁"动作 = 静默 fail-open。 |
| `acceptance` | 上述三个单测；`curl` 复现返回 400 且错误消息含 `10.0.0.0/33`。 |

### DR-03 · 编译结果不按内容共享：同一份 `IpRules` 被编译 S 次、驻留 S 份

| 字段 | 内容 |
|---|---|
| `id` / `type` / `severity` | DR-2026-11-21-03 / 设计 / **High** |
| `title` | `AccessPolicy::build` 对每个站点独立解析同一份组范围，编译结果既不共享也不复用 |
| `location` | 构建点 `pingap-plugin/src/waf.rs:989-995`（`ranges: IpRules::new(&rule.ip_ranges)`，**1 个调用点，按站点数执行 S 次**）；字符串来源 `pingwaf-agent/src/cache/mod.rs:3254-3265`；`SiteContext::build` 在 `waf.rs:728-749`。同类但未共享的还有：`waf.rs:1202-1211`（`BotPolicy.verified_ranges`）、`pingap-core/src/http_header.rs:603-611`（`ProxyTrust.trusted_ranges`） |
| `trigger`（反向例证） | 下一次把 Cloudflare 组同时用作"可信代理范围"和"IP 访问规则的封禁/放行列表"（现在就是支持的组合，`sites.trusted_proxy_group_ids` 与 `ip_access_rules.group_id` 各走一条路）：同一份 22 条范围会被编译成 **3 份**容器（`IpRules` + `ProxyTrust` + 若启用爬虫校验再加 `BotPolicy`），彼此不可复用。若把组换成 1000 条的运营商列表，S=100 站点即 100 × 58 KB ≈ 5.8 MB。编译期 CPU 也随之 ×S（`N=1000` 解析约 23 µs/站点）。 |
| `observed` | `IpAccessRule.ip_ranges` 是 `Vec<String>`，agent 侧**同时**保留这份字符串（`IpAccessRule.ip_ranges`，`cache/mod.rs:678`）和它的编译产物（`IpRule.ranges`），两套表示常驻。 |
| `expected` | 内容相同的范围集合在进程内只解析一次、只驻留一份（`Arc` 共享）。 |
| `evidence` | §2.1 数据流图；§2.4 的驻留估算；`S=100` 的规模在既有基准里是明确测过的场景（`results/0.32.4/scale.txt` 的 `sites=100` 行）。 |
| `fix suggestion` | **不碰协议的最小改法**：在 `pingap-plugin/src/waf.rs` 增加 `fn shared_ip_rules(ranges: &[String]) -> Arc<IpRules>`，按内容哈希（FNV-1a 或 `ahash` 对每个字符串字节做一次增量哈希）在进程级 `static IP_RULES_CACHE: LazyLock<DashMap<u64, Arc<IpRules>>>` 内复用；条目数超阈值时整体 `clear()`。这**完全照抄同文件已存在的 `PATH_EXCEPTION_CACHE` 模式**（`waf.rs:614-675`，含 256 条上限的整体清空），所以不是新模式。`IpRule.ranges` 改为 `Arc<IpRules>`，`AccessPolicy::evaluate`（`waf.rs:1019`）用 `rule.ranges.is_match_addr(&addr)`，`Arc` 解引用无额外成本。同一 helper 顺带服务 `BotPolicy.verified_ranges` 与 `ProxyTrust.trusted_ranges`（后者在 `pingap-core`，需先做 DR-06 的容器统一）。测试形态：`same_range_set_shares_one_compiled_copy`——两个站点配置相同的 `ip_ranges`，断言 `Arc::ptr_eq(rule_a.ranges, rule_b.ranges)` 且 `Arc::strong_count > 1`；`different_range_sets_do_not_share`；`pingap-util/src/ip.rs:108-156` 的两组语义测试全部保留。 |
| `blast radius` | 全局组被多站点引用、或被同一站点多处引用时；单站点单规则无收益。 |
| `acceptance` | 上述 `Arc::ptr_eq` 断言；`cargo test -p pingap-plugin waf` 全绿；`dhat`/`heaptrack` 下 `S=100 × 1000 条组`场景解析次数从 100 次降到 1 次（可用既有 `bench.rs` 风格加一个 bench 观测）。 |

> 与 DR-05 的关系：DR-03 只解决**进程内**重复编译；线缆上的 S 份字符串、`sites.json` 的 S 份落盘
> 仍然存在，必须靠 DR-05 才能去掉。两者可独立落地、按序推进（先 03 拿收益，再 05 拿结构）。

### DR-04 · 线性 CIDR 扫描 → 排序区间二分（消除大组的最坏路径）

| 字段 | 内容 |
|---|---|
| `id` / `type` / `severity` | DR-2026-11-21-04 / 设计 / **High** |
| `title` | `IpRules::is_match_addr` 对网段做 `Vec` 线性 `contains`，成本随组大小线性增长且 miss 最贵 |
| `location` | `pingap-util/src/ip.rs:93-100`（`self.ip_net_list.iter().any(..)`）；**受影响调用点 5**：`pingap-plugin/src/waf.rs:1019`（每请求 × 每条 IP 规则）、`waf.rs:1245`（每请求，验证爬虫）、`ip_restriction.rs`（每请求）、`cache.rs`（purge 校验）、`combined_auth.rs` |
| `trigger`（反向例证） | 运营方订阅一份 1000+ 条范围的列表（AWS/Azure 公开 JSON 就是这个量级，`validate_ip_ranges` 允许到 1 万条）并挂到 IP 访问规则上。之后**每个**不命中该组的请求都要走完 1000 次 `contains`：实测 1.32 µs/请求/规则；`N=10000` 时 12.96 µs。10 000 rps 下单条规则即吃掉约 13% 单核。下一次有人想"再加一层黑名单组"就会把这个成本简单相加——当前形状不会给出任何提示。 |
| `observed` | `hit`（早期命中）很快、`miss` 线性；`IpRules` 无任何索引或短路。 |
| `expected` | 查询成本与 N 近似无关，且构建期一次性付出可忽略的排序成本。 |
| `evidence` | §2.4 实测表：`N=10000` miss 12 955.8 ns → 排序区间 7.4 ns（**约 1 750×**）；构建成本仅 +18%；`N=22`（内置 Cloudflare 级）也从 80 ns → 3.8 ns。**并且内置快照的可合并冗余为 0**，说明收益来自索引而不是"收缩条目"。 |
| `fix suggestion` | 在 `IpRules` 内部把 `ip_net_list: Vec<IpNet>` 换成按族分开的**已排序、已合并区间** `Vec<(u128, u128)>`（v4 用 u32 窄化存储，v6 用 u128），查询用 `partition_point` 二分一次（`O(log n)`，实测 2.5–7.4 ns）。**不需要新依赖**：区间端点从 `ipnet` 已有的 `network()`/广播地址算得，工作量集中在 `pingap-util/src/ip.rs` 一个文件（约 70 行）。保留 `new`/`try_new`/`is_match`/`is_match_addr` 四个公开签名不变，`AHashSet` 仍用于裸 IP 精确命中（先查集合、再二分区间）。测试形态：`pingap-util/src/ip.rs:108-145` 的既有 `test_ip_rules` 直接覆盖语义（需同步改它对内部字段 `ip_net_list.len()` 的断言）；新增 `range_index_matches_linear_scan_on_random_sets`——随机生成 1000 组网段 + 1000 个地址，断言新实现与"朴素线性实现"逐点一致（含 `/0`、`/32`、`/128`、相邻但不相交前缀、v4/v6 混合）；`pingap-util/benches/bench.rs:31-50` 已有 `ip`/`ip net` 两组基准，扩展成 N ∈ {22, 145, 1000, 10000} 即可复现上表。 |
| `blast radius` | 所有用到 `IpRules` 的匹配（IP 访问规则、IP 限制插件、purge 白名单、组合认证、验证爬虫范围）。小列表（≤150）也有 21×–88× 的差距，只是绝对值仅数十 ns；大列表是数量级差异。 |
| `acceptance` | 随机对拍测试；`cargo bench -p pingap-util` 的 `ip net` 组在 N=10000 时 miss ≤ 20 ns；`cargo test` 全 workspace 绿。 |

### DR-05 · 组身份在链路上丢失：一个组在 5 处被展开成扁平清单

| 字段 | 内容 |
|---|---|
| `id` / `type` / `severity` | DR-2026-11-21-05 / 设计 / **Blocker（设计列，§5.1 "下一次性改动必然重现"）** |
| `title` | proto 只携带展开后的 `repeated string ip_ranges`，`group_id` 不上行，导致线缆/内存/落盘按站点数放大且无法协商去重 |
| `location` | 展开点 5 处：`grpc/config.rs:1013-1026`（路由门）、`:1204-1213`（规则引用组）、`:1228-1239`（全局/关联组）、`:1557-1573`（验证爬虫）、`:2049-2063`（可信代理）；聚合点 `:1821-1825`；协议 `pingwaf-proto/proto/control_plane.proto:798-809`（`IpAccessRule` 字段 1-8，无组 id）、`:1060-1064`（`SiteConfig` 字段 1-3）、`:334+`（`RuleBundle` 现最大字段 33） |
| `trigger`（反向例证） | **下一次改动**：给 IP Group 加一个"只在某些站点生效"的属性（或"组级 action 覆盖规则 action"，或"组变更只重推受影响的站点"）。这需要数据面知道"这条清单来自哪个组"——但链路上没有组 id，于是必须同时改 5 个展开函数、`IpAccessRule` proto、`CacheIpAccessRule`、`SiteContext::build`、以及落盘格式；漏改任何一处编译都能过（`ip_ranges` 仍是 `Vec<String>`），表现为"某一类规则不跟随组更新"，只有 E2E 才能发现。参考先例：0.32.16 的 path scope 就是这么静默失效的（`capabilities.rs:1-28` 自述）。 |
| `observed` | 100 站点 × 1000 条全局组 ≈ 5.8 MB 常驻 + 约 1.6 MB/次全量同步；`sites.json` 同步放大 S 倍（每条规则变更都触发整份重写，见 `RULE_FLUSH_DEBOUNCE_MS` 注释 `cache/mod.rs:1368-1375`）。服务端每次构建还会对同一组重复查库（`:1567` 每站点一次 `ip_groups` 查询）。 |
| `expected` | 同一份范围在网络/内存/磁盘上只出现一次，站点侧只引用一个 id；组更新能定向失效。 |
| `evidence` | §2.1 全链路图；`load_ip_groups`（`config.rs:362-382`）含全部 `is_global` 组，因此全局组必然进每个站点 bundle；(推测) 线缆放大后的尺寸：1 万条 ≈ 160 KB/站点，S=100 ≈ 16 MB 单条消息 > tonic 客户端默认 4 MiB 接收上限（`pingwaf-agent/src/client/mod.rs:341` 未设置 `max_decoding_message_size`，全仓无该调用）。 |
| `fix suggestion` | 分三步、每步可独立发布：**① 协议**：`IpAccessRule` 加 `string range_set_id = 9`；`SiteConfig` 加 `repeated IpRangeSet ip_range_sets = 4`（`message IpRangeSet { string id = 1; repeated string ranges = 2; }`）；`RuleBundle` 加 `repeated IpRangeSet ip_range_sets = 34`（推送单站点时带上它引用的那几个）。**② 协商**：沿用既有版本门（`capabilities.rs`，`MIN_AGENT_*` 常量 + `warn_scope_capability_gaps`）；`site_config_for`（`control_plane.rs:391-400`）手上已有 `agent::Model`，把"是否折叠为共享段"作为 `build_site_config` 的一个入参（`grpc/mod.rs:83,115,139,272,342` + `control_plane.rs:1298` 共 6 处调用需要传该标志，其中 `grpc/mod.rs:139` 是"按站点推给该站点的所有 agent"，需按 agent 版本分组）。**③ 回退**：低版本 agent 继续收展开形态（服务端保留两条路径直到最低支持版本跨越）。agent 侧 `RuleCache` 持 `DashMap<range_set_id, Arc<IpRules>>`，`SiteContext::build` 直接取 `Arc`——此时 DR-03 的内容哈希退化为 id 查找。测试形态：`shared_range_sets_are_sent_once`——3 个站点引用同一组，断言 `SiteConfig` 编码后该组字符串出现 1 次（用 `encoded_len` 或计数 `ip_ranges` 总长度）；`old_agent_still_gets_expanded_ranges`——构造 version < MIN 的 agent，断言展开形态且行为不变；`range_set_update_invalidates_only_referencing_sites`。 |
| `blast radius` | 全站点（全局组）；混合版本机群在 ③ 未完成前必须保持展开形态，否则**旧 agent 收到空 `ip_ranges` = 封禁组静默失效**（与 DR-02 同样的 fail-open 后果）。这是本项目里最需要"版本能力协商"的一处。 |
| `acceptance` | 上述三项测试 + E2E：3 站点共享 Cloudflare 组，抓 `SiteConfig` 帧验证组只出现一次；旧版本 agent（可用 `MIN_AGENT_*` 前面的 tag 构建）行为与今天逐字节一致。 |

### DR-06 · 七处"字符串 → CIDR 容器"重复实现，无效条目策略已漂移

| 字段 | 内容 |
|---|---|
| `id` / `type` / `severity` | DR-2026-11-21-06 / 设计 / **High** |
| `title` | 同一份"IP 段清单"被 7 个模块各自解析成各自的容器，取舍规则三套并存且已出现语义差 |
| `location` | 见 §2.2 表：`pingap-util/src/ip.rs:22-101`、`pingap-core/src/http_header.rs:395-421` 与 `:576-621`、`pingap-location/src/location.rs:415-421`、`pingap-plugin/src/waf.rs:1202-1211`、`pingwaf-waf/src/rules/expression.rs:190/586-598`、`pingwaf-agent/src/cache/mod.rs:1319-1333`；**受影响的构造点 9 个**（§2.2） |
| `trigger`（反向例证） | 下一次"必须支持 IPv4-mapped IPv6 写法"（今天就该支持：控制面自己在封禁路径里归一了，见 `cache/mod.rs:1319-1333`）。改 `IpRules` 一处不够——`ProxyTrust`、`BotPolicy`、`Location`、`CidrSet` 各有一份解析，漏改的那处仍会把 `::ffff:10.0.0.0/120` 存成 v6 网段，实测永不命中（§2.2 第 3 条），而**没有任何编译错误**。反过来"非法条目要报错"也一样：`IpRules::try_new` 报错、`IpRules::new` 丢弃、`Location` 报错、`TrustedProxies` 丢弃——四处策略，两处是安全决策路径。 |
| `observed` | 七份实现、三套无效条目策略、两套裸 IP 表示、一处做了跨族归一而六处没有。 |
| `expected` | 一个 `IpRules`（或 `IpRangeSet`）承担"字符串清单 → 可匹配容器"，各模块仅决定"非法条目是报错还是告警丢弃"。 |
| `evidence` | §2.2 完整表格（7 行 5 列，逐行给文件:行号）；§6 的解析矩阵证明 `::ffff:10.0.0.0/120` 的 `contains(v4)` 为 false。 |
| `fix suggestion` | 以 `pingap_util::IpRules` 为唯一容器（它已是 4 个调用点的现役实现），补两件事：`IpRules::from_values(values) -> (Self, Vec<String>)`（已存在，即 `parse`，只要公开）、`IpRules::normalize_mapped(bool)`（跨族归一开关，封禁路径的 `parse_entry_net` 逻辑内联进来）。然后按成本从低到高迁移：`TrustedProxies`（同一形状，纯删代码）→ `ProxyTrust`（改字段类型）→ `BotPolicy`（改字段类型）→ `Location`（保留"报错"策略，只换容器）。代价：`pingap-core` 与 `pingap-location` 目前**不依赖** `pingap-util`（已核对 `Cargo.toml`），需新增依赖边 `pingap-core → pingap-util`（无环：`pingap-util` 不依赖任何 pingap crate，但会代入 `aes-gcm-siv`/`toml`/`dirs` 等，需评估是否改为在 `pingap-core` 里放通用类型、由 `pingap-util` 反向 re-export）。`CidrSet` **不迁移**（见 §4 第 6 条：它是表达式内联字面量，语义不同）。测试形态：`pingap-util` 里一组"跨容器一致性"测试——同一批输入（含裸 IP、/32、/0、mapped-v6、非法值、前后空格）分别喂给 `IpRules` 与被迁移容器，断言匹配结果逐个相同；`api::ip_groups` 侧断言非法前缀被拒（与 DR-02 共用）。 |
| `blast radius` | 所有 IP 匹配面（访问规则、可信代理、爬虫校验、路由门、purge、组合认证）。 |
| `acceptance` | 一致性测试矩阵；`cargo tree -p pingap-core` 无新增非预期依赖；迁移后每个原容器只保留类型别名或直接删除。 |

### DR-07 · 封禁容器的字符串冗余：同一份 `site_id` / `ip` / `key` 在一条记录里存 4 份

| 字段 | 内容 |
|---|---|
| `id` / `type` / `severity` | DR-2026-11-21-07 / 设计 / **Medium** |
| `title` | 一条封禁记录在 `DashMap` 键、值体、CIDR 索引里重复持同一串字符，且写入时还多克隆一份 |
| `location` | `pingwaf-agent/src/cache/mod.rs:1296-1301`（`CidrEntry.key` 是 `blocked_ips` 键的完整副本）、`:2265-2300`（`block_ip`：`key.clone()` + `entry.clone()` 后写索引，`:2293`）、`:2235`（`cidr_index.entry(site_id.to_string())` 每次插入都构造 owned String）；**受影响调用点 2**：`pingap-plugin/src/waf.rs`（WAF 封禁判定后调用）、`client/mod.rs:909-922`（控制面 `BlockIp` 批量下发） |
| `trigger`（反向例证） | 下一次"给封禁记录加一个来源字段"（例如 `rule_id` 或 `event_id`）时，会沿着现有形状再塞一个 `String`——一条记录变成 5 个堆分配；上限 10 万条时再多约 4–6 MB。当前形状不会提示"这些字段都能从键推导"。 |
| `observed` | 每条约 4 个堆字符串（键、`entry.ip`、`entry.site_id`、`CidrEntry.key`）+ `reason`；`block_ip` 每次还额外做 `key.clone()` 与三字段 `entry.clone()`（纯浪费，随后原值即被丢弃）。 |
| `expected` | 站点 id 与原因按站点/按规则共享（`Arc<str>`）；能从键推导的字段不重复存；写路径零多余克隆。 |
| `evidence` | `size_of::<String>() = 24`（实测）；uuid 形态 `site_id`(36B) 每条各存一份；`block_ip` 的两次 `clone()` 见 `:2293` 与 `:2294`。上限常量 `MAX_BLOCKED_IP_ENTRIES = 100_000`（`:1381`）。 |
| `fix suggestion` | 三小步，可分别提交：**① 去掉写路径冗余**（零风险）：把 `:2293-2294` 调成先 `self.index_insert(site_id, &key, &entry)` 再 `self.blocked_ips.insert(key, entry)`，省 4 次分配/封禁。**② `site_id` 共享**：`BlockedIpEntry.site_id: Arc<str>`，插入时从 `CidrEntry`/规则缓存的既有 `Arc<str>` 复用（`cache/mod.rs:1935` 已有 `site_id_key: Arc<str>` 的先例）。**③ `CidrEntry` 只存 ip 后缀**：命中时再拼 `"site:ip"`（命中是少数，1 次分配可接受），省掉整键副本；`reason` 用一个按值去重的小 `DashMap<String, Arc<str>>`（原因取值天然有限：`"waf: <规则名>"`、`"rate limit: ..."`、`"manual: single"`）。合计估算 216 B/条 → 约 120–140 B/条，10 万条约 −7~9 MB（**估算**，以 ①②③ 全做为前提；只做 ①③ 约 −4~5 MB）。测试形态：`blocked_entry_bytes_shrink`——用 `std::mem::size_of::<BlockedIpEntry>()` 断言字段改造后的结构尺寸；`block_ip_allocates_no_duplicate_strings`——包一层计数分配器（或 `dhat` 断言 `total_blocks`）；既有 `:3799-3826`、`:3982-4008`、`:4100-4130` 三组语义测试必须原样通过（含 mapped-v6、过期清除、索引与主表配对）。 |
| `blast radius` | 主要是被封禁条目撑大的边缘容器；单站点少量封禁时收益可忽略。 |
| `acceptance` | 上述尺寸与分配断言；`blocked_ips.json` 落盘格式保持兼容（`site_id` 由 String 换 `Arc<str>` 后 serde 形态不变）。 |

### DR-08 · 两份 `validate_ip_ranges` 重复且以 O(n²) 去重

| 字段 | 内容 |
|---|---|
| `id` / `type` / `severity` | DR-2026-11-21-08 / 设计 / **Low** |
| `title` | 同一份 IP 段校验在两处各写一遍（仅上限不同），去重是 `Vec::contains` + 每轮 `to_string` |
| `location` | `pingwaf-server/src/api/ip_groups.rs:137-160`（上限 10000）与 `api/ip_rules.rs:158-192`（上限 1000）；逐点 `:155` / `:182` 的 `out.contains(&trimmed.to_string())`；**调用点共 4**（ip_groups create/update、ip_rules create/update 与 bulk import 经 `resolve_create_mode`） |
| `trigger`（反向例证） | 下一次要加"单组最多 N 条、且必须去重后计数"或"禁止 `/0`"这类规则时，两处必须同步改；漏一处就出现"IP 组能存、IP 规则不能存"的口径差——§4.4 第 5 条（校验只在部分写入路径）的典型形态。 |
| `observed` | 两函数体逐行相同，差异只有空列表处理与上限值；去重为 O(n²) 且每轮构造临时 `String`。 |
| `expected` | 一份校验 + 一份去重，参数化上限。 |
| `evidence` | 实测（`/tmp/ipbench` 复刻该写法）：n=1000 → 720 µs，n=5000 → 15.8 ms，n=10000 → **44.5 ms**；换 `HashSet` 后分别 72.5 µs / 198 µs / 285 µs（**156×**）。 |
| `fix suggestion` | 抽到 `api/common.rs` 一处 `fn validate_ip_ranges(ranges: &[String], limit: usize) -> Result<Vec<String>, ApiError>`，去重改 `HashSet<&str>`，并顺带把"整条必须是合法 IP 或 CIDR"（DR-02）一次修掉。测试形态：保留两侧既有测试（`ip_rules.rs:582-600` 已有 `ranges_are_validated_trimmed_and_deduped`），在 `common.rs` 加一份参数化测试覆盖两个上限与 `""`/纯空白/非法值；加一条 `dedupe_is_linear` 用 1 万条输入的耗时上限（或直接靠 n=1 万的单测跑进毫秒级）断言。 |
| `blast radius` | 控制面写入路径（阻塞 tokio worker 数十毫秒），不影响数据面。 |
| `acceptance` | 两个旧调用点删除、新函数被两侧复用；1 万条输入单测 < 5 ms。 |

### 3.9 附带观察（同一根因，不计入排序）

`build_site_config` 逐站点调用 `build_rule_bundle`（`grpc/config.rs:2111-2112`），后者每次都会重跑
**全局**查询：`load_site_policies`（全表扫 `site`，`:2026-2043`）、`defense_settings`、`error_pages`、
`cache_settings`、`origin_settings`、`log_settings`，以及 `load_verified_bot_ranges`（`:1567` 每站点
再查一次同一个 `ip_groups` 行）。S=100 时一次全量构建约 2400 次查询 + 约 1 万行重复读取。
这不是 IP 语义问题，但与 DR-05 是**同一个形状**（没有构建上下文，每个站点从头来）。
建议与 DR-05 一起评估：给 `build_site_config` 一个 `BuildContext`（组/设置查询一次），
`build_rule_bundle` 从中取。单独立项会与 DR-05 的改动冲突，故仅记录证据，不单独开记录。

---

## 4. 不适用项（明确排除，附理由）

| # | 方案 | 判定 | 理由与依据 |
|---|---|---|---|
| 1 | **RoaringBitmap / 任意压缩位图** 表示 IP 集合 | **不适用** | 位图要求固定宇宙：IPv4 全集 2^32 bit = **512 MiB**（每站点一份即不可行），IPv6 无法枚举。更关键是语义不匹配：CIDR 匹配不是"成员判定"而是"集合中存在一个覆盖我的元素"，位图无法表达前缀覆盖关系。位图的优势场景是**稠密精确集合**，而封禁集稀疏（上限 10 万 / 4.3e9 = 0.0023%），压缩收益消失。 |
| 2 | 通用 LPM trie（每节点 `Vec`/`HashMap`） | **不适用（对当前负载）** | 集合是"配置变更时整体替换、读多写零"，排序区间二分实测 miss 2.5–7.4 ns，内存连续、无指针追逐；trie 每节点至少一次缓存未命中。trie 只在**高频增量增删**时有优势，本场景没有增量插入（封禁走另一个容器）。 |
| 3 | Bloom 前置过滤 | **不适用** | 对 miss 能短路，但排序区间已把 miss 压到个位数纳秒，收益为负（多一次哈希）。且它对**允许列表**是错误方案：任何把 Bloom 结果直接当判定的实现都会引入假阳性 → 错误放行。 |
| 4 | 把 CIDR 展开成 IP 列表以求 O(1) | **不适用** | 一条 `/16` 就是 65 536 个地址；1000 条 `/16` = 6 500 万条，远超任何内存预算。 |
| 5 | 复合二进制键 `(site_idx: u32, ip: u128)` 取代 `"site:ip"` 字符串键 | **不适用（收益被覆盖）** | 技术可行且能省键字符串，但会改掉 `blocked_ips.json` 的字符串键格式与心跳上报字段（`client/mod.rs` 的 `to_proto_blocked_ip` 依赖 `ip`/`site_id` 字符串），迁移成本远高于 DR-07 的 ②③，收益更小。 |
| 6 | 把 `CidrSet`（`pingwaf-waf/src/rules/expression.rs:190`）并入统一容器 | **不适用** | 语义不同：它是 WAF 规则字面量 `in {..}` 的编译产物，随表达式生命周期存在，条目数 1–个位数；解析失败**必须让整条规则失效**（fail-closed 到"规则不部署"），并入通用容器会把"规则语法错误"降级为"运行期静默丢弃"——正是 DR-02 要消灭的那类降级。 |
| 7 | 控制面做超网合并（supernet collapse）后再下发 | **不适用** | 实测内置快照（Google/Yandex/Cloudflare）可合并冗余**为 0**（§2.4）；对运营方手写列表有收益但会改变"组内容"的可见语义（界面显示的清单少于粘贴的条目），需单独产品决策。 |
| 8 | 用依赖树里已有的 `ipnetwork 0.21` 替代 `ipnet` 做匹配 | **不适用** | `ipnetwork` 的 `contains` 同样线性比较，不解决问题，只增加依赖面与两套类型转换。 |

---

## 5. 验证建议

四层，每层的通过判据都是**可观察断言**，不依赖实现细节。

### L1 单元测试（改动即需带上）

| 项 | 测试形态 | 断言 |
|---|---|---|
| DR-01 | `cidr_slow_path_takes_clock_once` | 注入 1000 条未过期 + 1 条过期 CIDR，查询结果不变；时钟调用计数 = 1 |
| DR-02 | `rejects_invalid_prefix_len`（API）、`invalid_range_is_logged_not_silent`（agent） | `10.0.0.0/33`、`2001:db8::/129`、`10.0.0.0/abc` → 400 且消息含该值；agent 侧不再静默丢弃 |
| DR-03 | `same_range_set_shares_one_compiled_copy` | 两站点同范围 → `Arc::ptr_eq` 为真、`strong_count > 1` |
| DR-04 | `range_index_matches_linear_scan_on_random_sets` | 随机 1000 组 × 1000 地址，与朴素线性实现对拍逐点一致（含 `/0`、`/32`、`/128`、v4/v6 混合、mapped-v6） |
| DR-05 | `shared_range_sets_are_sent_once` / `old_agent_still_gets_expanded_ranges` | 3 站点共享组时编码后组字符串只出现一次；低版本 agent 收到展开形态且行为与今日一致 |
| DR-06 | `container_consistency_matrix` | 同一批输入分别喂 `IpRules`/`ProxyTrust`/`BotPolicy`/`Location`，匹配结果逐个相同 |
| DR-07 | `blocked_entry_bytes_shrink` / `block_ip_allocates_no_duplicate_strings` | `size_of` 下降；单次封禁的 String 分配数从 4 降到 ≤1；既有 3 组语义测试原样通过 |
| DR-08 | `dedupe_is_linear` | 1 万条输入 < 5 ms（现状实测 44.5 ms） |

### L2 基准（回归门）

- `cargo bench -p pingap-util`：把 `benches/bench.rs:31-50` 的 `ip` / `ip net` 扩成
  `N ∈ {22,145,1000,10000}` × `{hit_first, hit_last, miss}`。**判据**：DR-04 后 `miss` 全程 ≤ 20 ns
  且不随 N 增长；`hit_first` 不回退超过 2×。
- agent 侧：`blocked_lookup` 在 `K ∈ {16,128,1024,8192}` 的 ns/op。**判据**：DR-01 后 K=1024 ≤ 2 µs。

### L3 集成 / E2E

1. 3 个站点引用同一 IP Group（先手工 1000 条，再用 AWS/Azure 公开清单），抓 `RegisterAgentResponse`
   与 `ServerCommand::UpdateSite` 的帧。**判据**：DR-05 后该组字符串在帧内出现 1 次，帧长与
   `sites.json` 大小同比降至 1/S 量级；DR-03 后 agent 侧解析次数为 1（可临时加计数器）。
2. 旧版本 agent（用 `MIN_AGENT_*` 之前的 tag 构建）接同一控制面，跑 IP 封禁/放行用例。
   **判据**：行为与今日逐字节一致——这是 DR-05 的发布门，不能省。
3. `10.0.0.0/33` 端到端：DR-02 前为 201 且数据面静默失效，修复后 400。
4. mapped-v6 组（`::ffff:203.0.113.0/120`）：DR-06 前后各跑一次。**判据**：修复后 v4 客户端命中。

### L4 负载与内存

- 工具：`dhat`（仓库已有先例，见 `results/agent-memory-profile-47.88.23.193.md`）或 `heaptrack`。
- 场景：`S=100`，每组 1000 / 10000 条，固定 QPS，改造前后各一轮形成对照表。

| 指标 | 采集点 | 期望方向 |
|---|---|---|
| agent RSS / `sites.json` 字节数 | 进程统计 / 落盘文件 | DR-03/05 后随组大小下降 |
| `IpRules` 构建次数与耗时 | 构建路径临时 `tracing` 计数 | DR-03 后 S → 1 |
| IP 匹配 CPU 占比 | `perf` / pyroscope（仓库有 `pingwaf-profiler`） | DR-04 后降到可忽略 |
| `blocked_lookup` p99 | WAF 插件内 span | DR-01 后下降一个数量级（K≥128 时） |
| 配置同步帧大小 / 解码失败数 | gRPC 层日志 + `Status` 错误 | DR-05 后不再逼近 4 MiB |

### 待证实项（本报告未做）

| # | 结论 | 状态 | 验证方法 |
|---|---|---|---|
| 1 | tonic 客户端默认 4 MiB 接收上限使"大组 × 多站点"的 `SiteConfig` 解码失败 | **推测** | 核实 tonic 0.14 的 `DEFAULT_MAX_RECV_MESSAGE_SIZE`；或构造 1 万条组 × 100 站点，观察 agent 首注册是否报 `ResourceExhausted`；或显式设 `max_decoding_message_size(16 << 20)` 后对比是否消失 |
| 2 | 10 万封禁条目实际 RSS 约 20–25 MB | **估算**（按 216 B/条推算） | `dhat` 下灌 10 万条 `block_ip` 后取 `total_bytes` |
| 3 | 运营方真实订阅组的条目数分布 | **未知** | 生产库 `SELECT action, array_length(ip_ranges,1) FROM ip_groups` 取分位数，据此决定 DR-04 是 High 还是 Medium |

### 回滚门

- DR-04 / DR-06 涉匹配语义：回滚判据固定为"随机对拍测试失败"或"E2E IP 封禁用例回归"。
- DR-05 涉协议：必须保留服务端展开路径至少一个发布周期（`MIN_AGENT_*` 下移时才删）。

---

## 6. 附：测量方法与复现

一次性工程建在 `/tmp/ipbench`（**不在仓库内**，`git status` 无新增源码改动）。
依赖取自本机 cargo registry 缓存，`--offline` 构建：

```
cargo new /tmp/ipbench --bin
# Cargo.toml: ipnet =2.12.2 / ahash 0.8 / chrono 0.4(clock,std)
cd /tmp/ipbench && cargo build --release --offline && ./target/release/ipbench
```

三份被测代码全部**从仓库原样复制或等价复刻**，以保证测量对象就是线上逻辑：

1. `IpRules`（`pingap-util/src/ip.rs:22-101`）逐行复制（`ip_net_list` 线性 + `AHashSet` 精确）；
   对照组为"排序区间二分"（`Vec<(u32,u32)>`/`Vec<(u128,u128)>` + `partition_point`）与
   "前缀长度分桶"（每长度一个 `AHashSet<u32/u128>`）。
2. 封禁慢路径复刻 `cache/mod.rs:2209-2225` 的循环体，只改 `Utc::now()` 的位置。
3. `validate_ip_ranges` 复刻 `api/ip_groups.rs:143-158` 的 `out.contains(&trimmed.to_string())`。

**解析语义矩阵**（解释 DR-02 / DR-06 的成因，`IpNet::from_str` 与 `IpAddr::from_str` 双失败即被静默丢弃）：

| 输入 | `IpNet` | `IpAddr` | 现行 agent 行为 |
|---|---|---|---|
| `10.0.0.0/8` | ok | err | 进网段表 |
| `10.0.0.5/24` | ok（保留 host bits，`contains` 仍正确） | err | 进网段表（与 `10.0.0.0/24` 视为两条） |
| `10.0.0.0/33` | **err** | **err** | **静默丢弃** |
| `2001:db8::/129` | **err** | **err** | **静默丢弃** |
| `10.0.0.0/abc`、`/-1`、`/8#x` | **err** | **err** | **静默丢弃** |
| `::ffff:10.0.0.0/120` | ok | err | 进 v6 网段表，`contains(10.0.0.9) == false`（客户端已折成 v4） |

**本次未做**：未运行 `cargo test` / `cargo bench`（只读评审，不触发热编译与目标目录变更）；
未实测 tonic 帧上限（见 §5 待证实项 1）；未在生产库统计真实组大小（待证实项 3）。

---

## 7. 一句话结论

**先做三件便宜事**（DR-01 循环外取时钟、DR-02 校验前缀长度、DR-03 内容哈希共享编译结果），
**再做一个结构性正确的中等改动**（DR-04 排序区间二分，无新依赖），
**最后才动协议**（DR-05 把 `group_id` 上行 + 共享段，必须带版本协商，否则旧 agent 会静默丢封禁组）。
`IpRules`/`TrustedProxies`/`ProxyTrust`/`Location`/`BotPolicy` 五份实现的合并（DR-06）是
DR-03/DR-04 的地基，建议与 DR-04 同批推进，否则下一份新容器会再抄一遍。
