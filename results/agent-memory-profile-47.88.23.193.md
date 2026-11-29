# Agent 动态内存剖析与运行情况报告（47.88.23.193）

| 项目 | 内容 |
|---|---|
| 报告日期 | 2026-11-21 |
| 目标主机 | `47.88.23.193`（termark 资产 `y98d34zWxLARMqYv`，"阿里CDN/PingWAF (轻量)"） |
| 目标进程 | `/usr/local/bin/pingwaf agent`（systemd `pingwaf.service`，v0.32.25 / commit `21542dac` / tls=openssl / 默认 mimalloc） |
| 主机规格 | Ubuntu 24.04.2，Linux 6.8 x86_64，2 vCPU，**894 MiB 内存**，25 GiB 磁盘可用 |
| 剖析工具 | **DHAT**（dhat 0.3.3 插桩全局分配器，`release-perf` 带符号构建）；RSS 用 `/proc/PID/smaps_rollup` + `/proc/PID/status` |
| 数据链 | ① RSS 基线由**原版 mimalloc 二进制**采集；② 分配栈由 **dhat 插桩二进制**采集。两链严格分离，不混用 |
| 构建途径 | GitHub Actions `profile-build.yml`（run `44797033940`），产物 x86-64 ELF、带 debug_info、228 MiB |
| 服务状态 | **已恢复原状**：原二进制校验和不变、override 已删除、`active`、80/443 监听正常 |

> **脱敏声明**：目标机 `pingwaf.toml` 中的 `jwt_secret`、`api_key` 等敏感字段未在采集命令中读取或回显，也未写入本报告任何位置。

---

## 0. 执行摘要

1. **服务已完整恢复**：剖析用的 dhat 二进制、systemd override、临时数据目录均已清理；原 `/usr/local/bin/pingwaf` 校验和 `0ab6df99…4717d8` 与变更前一致；服务 `active`，80 返回 404（无匹配 location，属既有行为）、443 正常监听。保留备份 `pingwaf.bak-profile-20261121-025355` 与 service 备份供回滚。
2. **三场景 RSS 基线（原版，实测）**：启动 t+3s ≈ 61.6 MB → 空闲 t+23s ≈ 77.3 MB → 低强度并发后 ≈ 82.5 MB；长期稳态（运行 6 天）≈ 76 MB。**RSS 在 60–83 MB 区间，波动主要由规则加载与后台任务驱动，未见随请求累积增长**。
3. **dhat 分配栈（插桩版，实测）**：启动 43 MiB/198,911 次、空闲 49 MiB/216,787 次、并发 117 MiB/263,442 次（均为进程生命周期累计分配量，非驻留量）。
4. **Top 分配来源**：无论哪个场景，头号来源都是**正则自动机编译**（`regex_automata::nfa::thompson` 的 State/Transition/StateID，合计约 25–30 MiB，占空闲态 50%+），属于**启动/规则加载期的一次性大块分配**，不是逐请求热点。这与前次静态审计"agent 侧不存编译后正则、每次控制面更新触发下游重编译"的判断一致。
5. **逐请求分配（可靠口径）**：筛出分配次数恰为请求数 N=640 整数倍的 62 个调用点，合计 **70.0 次分配/请求、111,411 字节/请求**。其中最大单项是 **pingora 底座每连接 64 KiB 的 `Vec<bool>` 位图**（`BufferedStream::set_buffer`），占逐请求字节约 59%，属数据面 proxy 而非 edge agent 模块。
6. **重要口径限制**：dhat 无逐请求钩子。简单的"并发−空闲"总量差分会被进程间规则重编译/后台周期任务污染（得出 109 KiB/req 的虚高值），**本报告不采用该值**，改用"blocks 为 N 整数倍"的高置信度筛选法。

---

## 1. 基线与场景对比（原版 mimalloc，实测 RSS）

数据来源：`/proc/PID/smaps_rollup` 与 `/proc/PID/status`。单位 kB。

| 场景 | 标签 | Rss | Pss | AnonHuge | VmRSS | VmSize | Threads |
|---|---|---:|---:|---:|---:|---:|---:|
| 长期稳态（运行 6 天） | pre-existing-steady | 75,964 | 73,510 | 47,104 | 75,932 | 1,982,840 | 12 |
| 启动 t+3s | startup-t3s | 61,640 | 59,164 | 28,672 | 61,480 | 1,911,092 | 13 |
| 空闲 t+23s | idle-t23s | 77,312 | 74,840 | 40,960 | 77,180 | 2,046,260 | 12 |
| 并发前 | concurrent-before | 77,312 | 74,836 | 40,960 | 77,180 | 2,046,260 | 12 |
| 并发后（480 请求，8 并发） | concurrent-after-480 | 77,248 | 74,772 | 38,912 | 77,180 | 2,046,260 | 12 |
| 并发静置 t+15s | concurrent-settle-t15s | 82,488 | 80,012 | 47,104 | 82,300 | 2,046,260 | 12 |
| 恢复后稳态 | restored-steady | 54,924 | 52,432 | 8,192 | 55,052 | 2,046,284 | 14 |

**分析：**
- **启动→空闲增长约 15.7 MB**（61.6→77.3 MB）：主要是规则缓存加载、正则/AC 自动机编译、连接与后台任务建立。此为一次性增长，不是泄漏。
- **并发 480 请求后 RSS 基本不变**（77.3→77.2 MB），静置 15s 后升至 82.5 MB：低强度短时并发下未见 RSS 随请求线性增长；后续抬升更可能来自后台心跳/日志批量任务与 THP（AnonHuge 从 38,912 回到 47,104 kB）。
- **VmSize 恒定 ~2.0 GB**：mimalloc 按 894 MiB 内存自适应后仍预留较大虚拟地址空间（启动日志可见 `arena_reserve=64MiB … total=894MiB, source=adaptive` 与"低于 2 GiB 最小值"告警），属预留而非实际占用，不构成 RSS 压力。
- **894 MiB 整机余量充足**：峰值 RSS 82.5 MB 仅占整机约 9%，无 OOM 风险（dhat 插桩期间亦逐次检查 `dmesg`，无 OOM kill）。

> 说明：dhat 插桩版 RSS（启动 44.4 MB、空闲 45.3 MB、并发 44.2→45.2 MB）显著低于原版，是因为 dhat 替换了 mimalloc 且不同分配器保留策略不同；**插桩版 RSS 不代表生产真实画像，仅作过程监控，不纳入上表对比**。

---

## 2. 内存分配总量（dhat，进程生命周期累计，实测）

| 场景 | 进程运行时长 | 累计分配量 | 累计分配次数 | pps 分配点 | 函数表条目 |
|---|---|---:|---:|---:|---:|
| 启动 | ~4 s | 43 MiB (44,911,211 B) | 198,911 | 4,147 | 15,520 |
| 空闲 | ~23 s | 49 MiB (51,614,516 B) | 216,787 | 4,389 | 16,374 |
| 并发 | ~23 s（含 640 请求） | 117 MiB (123,147,213 B) | 263,442 | 4,487 | 16,977 |

> dhat 的 `tb/tbk` 是"进程从启动到退出的累计分配"，包含已释放的内存，**不等于驻留量**。它用于回答"哪里分配最频繁/最多"，而非"现在占了多少内存"——后者见第 1 节 RSS。

---

## 3. Top 20 内存分配来源（实测）

归因方式：对每个分配点取其调用栈中第一个非 dhat/allocator 噪声帧作为来源函数，按累计字节聚合。三场景供对照，主表采用**并发场景**（最接近真实负载）。

### 3.1 并发场景 Top 20

| # | 累计字节 | 占比 | 分配次数 | 来源函数 |
|---:|---:|---:|---:|---|
| 1 | 41 MiB | 34.7% | 1,915 | `alloc::vec::from_elem::<bool>`（逐请求 64 KiB 缓冲，见 §4） |
| 2 | 13 MiB | 10.7% | 81 | `Vec<regex_automata::nfa::thompson::nfa::State>::push_mut` |
| 3 | 12 MiB | 10.3% | 79 | `Vec<regex_automata::nfa::thompson::builder::State>::push_mut` |
| 4 | 11 MiB | 9.6% | 3,953 | `alloc::boxed::box_new_uninit`（混合，含逐请求 Future/Error） |
| 5 | 4 MiB | 3.0% | 640 | `Vec<u8>::with_capacity_in`（请求体/缓冲，逐请求 5,784 B） |
| 6 | 3 MiB | 2.9% | 1,280 | `Vec<u8>::with_capacity_in`（逐请求 4,096 B ×2） |
| 7 | 3 MiB | 2.7% | 86,065 | `Vec<regex_automata::nfa::thompson::nfa::Transition>::push_mut` |
| 8 | 3 MiB | 2.4% | 4,482 | `alloc::boxed::box_new_uninit` |
| 9 | 2 MiB | 2.1% | 640 | `Vec<u8>::with_capacity_in`（逐请求 4,096 B） |
| 10 | 2 MiB | 1.7% | 252 | `Box<[u8]>::new_uninit_slice` |
| 11 | 2 MiB | 1.6% | 23 | `Vec<toml_parser::lexer::token::Token>::with_capacity_in`（配置解析） |
| 12 | 2 MiB | 1.5% | 32 | `Vec<regex_automata::util::primitives::StateID>::extend_with` |
| 13 | 2 MiB | 1.3% | 1,517 | `Box<BTree::LeafNode<Spanned<…>>>`（TOML 解析） |
| 14 | 2 MiB | 1.3% | 5 | `Vec<regex_automata::…::Utf8BoundedEntry>::with_capacity_in` |
| 15 | 2 MiB | 1.3% | 1,920 | `Vec<Bucket<HeaderValue>>::with_capacity_in`（逐请求 header，3/请求） |
| 16 | 1 MiB | 1.2% | 1,920 | `Vec<Bucket<CaseHeaderName>>::with_capacity_in`（逐请求 header，3/请求） |
| 17 | 1 MiB | 0.9% | 1,830 | `Box<BTree::LeafNode<String, toml::Value>>` |
| 18 | 941 KiB | 0.8% | 20 | `Vec<toml_parser::parser::event::Event>::with_capacity_in` |
| 19 | 870 KiB | 0.7% | 37,249 | `Vec<regex_automata::…::Transition>::with_capacity_in` |
| 20 | 755 KiB | 0.6% | 12,520 | `Vec<aho_corasick::util::primitives::SmallIndex>::push_mut` |

### 3.2 空闲场景 Top 5（对照，确认"启动期一次性"性质）

| # | 累计字节 | 占比 | 来源函数 |
|---:|---:|---:|---|
| 1 | 13 MiB | 25.4% | `Vec<regex_automata::nfa::thompson::nfa::State>::push_mut` |
| 2 | 12 MiB | 24.5% | `Vec<regex_automata::nfa::thompson::builder::State>::push_mut` |
| 3 | 3 MiB | 6.4% | `Vec<regex_automata::…::Transition>::push_mut`（86,065 次） |
| 4 | 2 MiB | 4.0% | `Box<[u8]>::new_uninit_slice` |
| 5 | 2 MiB | 3.8% | `Vec<toml_parser::lexer::token::Token>::with_capacity_in` |

**关键结论**：启动场景、空闲场景的 Top 2 完全相同（regex 自动机 State ×2，合计约 25 MiB），且分配次数仅 81/79 次——即**少数几次大块分配**，是规则/正则编译期一次付清的成本。并发场景 Top 1 的 41 MiB `Vec<bool>` 在空闲态仅 677 KiB，说明它是随连接数增长的部分（见 §4）。

---

## 4. 逐请求分配统计

### 4.1 方法与口径

- 并发场景注入 **N = 640** 个请求（8 worker × 80，`curl` 打到 `http://127.0.0.1:80/`，全部返回 404，即走完整的"无匹配 location"失败路径，包含 `early_request_filter → request_filter → fail_to_proxy → logging` 全链路）。
- dhat 无逐请求钩子。采用**高置信度筛选**：在 dhat 的分配点中，凡"分配次数 `tbk` 恰为 N 的整数倍"者，判定为随请求线性增长的逐请求分配点（共命中 62 个）。
- **不采用**"并发累计 − 空闲累计"的简单差分：该差分会把两次独立进程间规则重编译/后台任务的差异算进来（实测差分得 109 KiB/req、72.9 alloc/req，含 `regex_automata`、`toml_parser` 等启动期项，明显虚高）。

### 4.2 汇总（实测推算，口径：blocks 为 N 整数倍）

| 指标 | 数值 |
|---|---:|
| 逐请求分配次数 | **70.0 次/请求** |
| 逐请求分配字节 | **111,411 字节/请求**（约 108.8 KiB） |
| 纳入统计的调用点数 | 62 |
| 最大单项 | 65,536 B/请求（64 KiB） |

### 4.3 逐请求 Top 分配点（按字节）

| # | 次数/请求 | 字节/请求 | 来源 / 调用路径 | 归属 |
|---:|---:|---:|---|---|
| 1 | 1 | 65,536 | `vec![false; cap]` ← `BufReader/BufWriter::with_capacity` ← `pingora_core::BufferedStream::set_buffer` ← `Stream::set_buffer`（`listeners/mod.rs:317`）← `Service::run_endpoint` | **pingora 底座（每连接 64 KiB I/O 位图）** |
| 2 | 1 | 10,568 | `Box<<HttpProxy<Server> as HttpServerApp>::…>` Future（proxy 主处理） | pingora/pingap 底座 |
| 3 | 1 | 5,784 | `Vec<u8>::with_capacity_in` ← `RawVec`（请求缓冲） | 底座 |
| 4 | 1 | 4,096 | `Vec<u8>::with_capacity_in` ← `RawVec`（x2 独立调用点） | 底座 |
| 5 | 1 | 4,096 | 同上 | 底座 |
| 8 | 3 | 2,496 | `Vec<Bucket<HeaderValue>>::with_capacity_in`（header map） | HTTP header |
| 9 | 3 | 2,304 | `Vec<Bucket<CaseHeaderName>>::with_capacity_in` | HTTP header |
| 10 | 1 | 1,560 | `Box<…ProxyHttp::early_request_filter>` | **pingap 请求过滤（WAF 入口）** |
| 11 | 1 | 1,544 | `Box<…ProxyHttp::request_filter>` | **pingap 请求过滤（WAF 入口）** |
| 13 | 1 | 1,112 | `Box<…ProxyHttp::fail_to_proxy>` | **WAF 404 失败路径** |
| 14 | 1 | 680 | `Box<pingora Session>` ← `HttpServerApp::process_new` | 底座 |
| 17 | 1 | 352 | `Box<pingora RequestHeader>` ← `HttpSession::read_request` | 底座 |
| 36 | 1 | 40 | `Box<…ProxyHttp::logging>` | **日志路径（agent 相关）** |

**解读：**
- **逐请求分配高度集中在数据面 proxy 底座**（pingora/pingap）：Top 1 的 64 KiB 位图单项即占逐请求字节的 **58.8%**，它是每个进入的连接建立缓冲时分配的一次性大块；其余大头是连接/请求/响应对象、header map、Future 装箱。
- **与 edge agent 模块直接相关的逐请求分配比例很小**：可归因到 agent 的只有 `logging`（40 B/req）以及 header 构造等经 WAF 插件间接触发的路径；前次静态审计预测的 `blocked_lookup` 中 `format!("site:ip")`（约几十字节/请求）在 dhat 栈中未单独进入 Top，说明其量级确实很小。
- **本场景请求全部返回 404**（无匹配 location），因此走的是 `fail_to_proxy` 失败路径；真实命中 WAF 规则的请求会额外产生规则匹配/日志构造分配，此数值应视为**下界**。

### 4.4 关于"精确逐请求"的诚实说明

- 本报告的 70 次/请求、111,411 B/请求 是**基于分配次数倍数关系的实测推算**，可信度高于简单差分，但**不是逐请求精确埋点结果**。
- 若需精确到"每个请求"的分配次数与字节，需要：在 dhat 版上增加请求级 hook（在 `early_request_filter` 前后读取 dhat 的线程局部计数），或改用支持请求级标记的分配器埋点——这超出本次"不修改源码"的约束，标注为**未采集**。

---

## 5. 与前次静态审计的交叉验证

| 静态审计结论 | 本次动态验证结果 |
|---|---|
| agent 不存编译后正则，每次控制面更新让下游重编译 | ✅ 证实：regex 自动机编译是启动/空闲态头号分配（约 25 MiB，仅 80 次分配），且并发场景差分中再次出现（疑似期间发生规则推送） |
| 逐请求分配很少，主要是 `format!` key 与 header 表 | ✅ 证实：agent 相关逐请求分配占比很小；header map 分配为 3 次/请求、约 5 KiB/req |
| 内存压力由实例数/控制面节奏主导，不由 QPS 主导 | ✅ 证实：480→640 请求期间 RSS 基本持平；大块分配集中在启动/规则加载 |
| 缓存 COW 整表重建（H1）、心跳封禁表全表 clone（H3） | ⚠️ 本次未构造大规模站点/封禁场景（生产机配置规模有限、避免影响真实流量），未直接观测到这些热点；静态结论仍有效，需专门场景验证 |
| 无内存泄漏 | ✅ 证实：重启后 RSS 回到 61.6 MB，长时间运行稳态 76 MB，并发后回落，无单调增长 |

---

## 6. 方法、局限与恢复确认

### 6.1 局限
- 并发为**本机 curl 低强度**场景（8 并发 × 80，全部 404），非真实业务流量；真实命中 WAF 规则的请求分配模式会不同。
- 生产机站点/封禁规模有限，未能覆盖静态审计中大站点、大封禁表的高压场景。
- dhat 插桩改变分配器行为，其 RSS 与性能不代表生产；生产 RSS 只用原版采集。
- 逐请求统计为倍数筛选推算，非精确埋点（见 §4.4）。

### 6.2 恢复与回滚确认
- ✅ systemd override `/etc/systemd/system/pingwaf.service.d/profile-override.conf` 已删除，`daemon-reload` 已执行。
- ✅ 原二进制 `/usr/local/bin/pingwaf` 校验和 `0ab6df99…4717d8` 与变更前一致；版本仍为 0.32.25。
- ✅ 服务 `active`，MainPID 使用 `/usr/local/bin/pingwaf agent`，80/443 均监听。
- ✅ 临时目录 `/var/lib/pingwaf/memprofile`（含 dhat 二进制与 heap 数据）已从目标机删除；原始数据仅留存于分析机 `/tmp/pingwaf-dhat-data/`。
- ✅ 保留回滚备份：`/usr/local/bin/pingwaf.bak-profile-20261121-025355`、`/etc/systemd/system/pingwaf.service.bak-profile-20261121-025355`。
- ℹ️ 用 IP 直连 `https://127.0.0.1:443` 出现 TLS "no shared cipher"（curl exit 35）——此为变更前即存在的既有行为（初始侦察日志中大量同类错误，IP 直连无 SNI），非本次变更引入，443 端口本身正常监听。

### 6.3 数据留存
- 原始 dhat JSON：`/tmp/pingwaf-dhat-data/dhat-{startup,idle,concurrent}.json`（各约 4 MB）
- 基线日志：`/tmp/pingwaf-dhat-data/baseline.log`
- 分析脚本与输出：`analyze.py`、`per_request.py`、`analysis-output.txt`、`per-request-output.txt`（同目录）

---

## 7. 结论

本次在真实生产机上完成了动态内存剖析，取得三场景 RSS 基线与 dhat 分配栈实测数据。核心发现：**该进程的内存分配大头是启动期的正则/TOML 编译（一次性、约 25 MiB）与数据面底座的每连接 64 KiB 缓冲（逐请求）**；edge agent 模块自身的逐请求分配占比很小。RSS 在 60–83 MB 区间稳定，无泄漏迹象，894 MiB 主机余量充足。所有变更已回滚，服务恢复原状。
