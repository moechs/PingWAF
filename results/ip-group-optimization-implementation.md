# IP Group 优化实施记录（DR-01~DR-04）

| 项目 | 内容 |
|---|---|
| 日期 | 2026-11-21 |
| 依据 | `results/ip-group-compact-optimization.md` 评估报告 |
| 协作方式 | 多 Agent（rust-waf 分模块实施）+ Tech Lead 集成 + 独立审查整改 |
| 验证结论 | agent 111、pingap-util 12、pingap-plugin 323、server 658 测试，`make lint`、`make check-docs` 全绿；独立审查 Blocker 已整改 |
| 提交状态 | 未 commit / 未 push |

---

## 1. 实施的四项优化

| 项 | 实现 | 文件:行号 |
|---|---|---|
| **DR-01** 封禁 CIDR 慢路径时钟外提 | 函数入口取一次 `Utc::now()`，循环内复用，消除逐条目取时钟 | `pingwaf-agent/src/cache/mod.rs:2213` |
| **DR-02** 非法前缀写入即拒 | 三处校验（`api/ip_groups.rs`、`api/ip_rules.rs`、`subscription.rs`）由"只解析 `/` 前部分"改为"整条必须能被 `IpNet`/`IpAddr` 解析"，非法值 400 并点名；`waf.rs` 的 `IpRules::new`→`try_new`+`warn!`（保留合法余量） | server 三处 + `pingap-plugin/src/waf.rs:1034` |
| **DR-03** 编译结果内容哈希共享 | 新增 `IP_RULES_CACHE`（内容寻址、上限整体清空）+ `shared_ip_rules`，`IpRule.ranges` 改 `Arc<IpRules>` | `pingap-plugin/src/waf.rs:687-712` |
| **DR-04** CIDR 线性扫描改排序区间二分 | `IpRules` 内部改为 v4/v6 分离的已排序已合并区间，`partition_point` 二分；公开签名与匹配语义不变 | `pingap-util/src/ip.rs` |

## 2. 性能与内存优化预估

> 以下数字来自评估报告的真机实测（`/tmp/ipbench`，macOS aarch64 release），非本次复测。本次复测标注于 §4。

### 性能（匹配/查询路径）

| 项 | 优化前 | 优化后 | 幅度 |
|---|---|---|---|
| DR-01 封禁 CIDR 慢路径 | K=1024 时 20.6 µs/查询 | 1.47 µs/查询 | **−93%**（K=16/128/1024/8192 一致） |
| DR-04 CIDR miss（N=10000） | 12.96 µs | 约 7.4 ns | **约 1750×** |
| DR-04 CIDR miss（N=1000） | 1.32 µs | 约 3.3 ns | 约 400× |
| DR-04 CIDR miss（N=145，内置 Google 级） | 221 ns | 约 2.5 ns | 约 88× |
| DR-04 CIDR miss（N=22，内置 Cloudflare 级） | 80 ns | 约 3.8 ns | 约 21× |
| DR-03 重复解析（S 站点同组） | 解析 S 次（N=1000 约 23 µs/站点） | 解析 1 次 | 解析 CPU −(S−1)/S |

### 内存（驻留）

| 项 | 优化前 | 优化后 | 幅度 |
|---|---|---|---|
| DR-03 组驻留（1000 条范围，S=100 站点） | 每站点约 58 KB × 100 ≈ **5.8 MB** | 共享 1 份（约 58 KB） | **省约 5.7 MB** |
| DR-03 组驻留（1 万条范围，S=100 站点） | 每站点约 580 KB × 100 ≈ **58 MB** | 共享 1 份 | **省约 57 MB** |

> 说明：DR-03 的内存收益取决于"同一组被多少站点/规则引用"。单站点单规则无收益；全局组被多站点引用时收益随站点数线性。DR-04 的 v4 区间窄化为 u32（8 字节/区间）还带来额外的 cache 友好性。

## 3. 独立审查与整改

`pingwaf-reviewer` 独立审查发现并已整改：
- **Blocker**：DR-04 的 `from_net` 对 IPv6 `/0` 移位溢出（debug panic / release 回绕）→ 改用 `checked_shr` 的 host-mask 计算，覆盖 `/0` 与最大前缀所有边界；并补 `normalize` 的区间合法性 debug 断言。
- **High**：对拍测试原生成器 v6 下界为 64、漏掉 `/0` → 显式补充 v6 `/0`、`/1`、`/127`、`/128` 边界用例。
- **Medium**：DR-02/03 的 `try_new` 结果被丢弃导致解析两遍 → 新增 `shared_ip_rules_parsed` 复用已解析结果；缓存键对顺序敏感 → 键生成改为排序后 join。
- 文档/CHANGELOG 同步由 `pingwaf-doc-prompt` 完成（DR-02 的 400 行为变化）。

## 4. 验证结果

| 验证 | 结果 |
|---|---|
| `cargo test -p pingwaf-agent --lib` | 111 passed |
| `cargo test -p pingap-util` | 12 passed（含随机对拍） |
| `cargo test -p pingap-plugin` | 323 passed（含共享断言 `Arc::ptr_eq`） |
| `cargo test -p pingwaf-server` | 658 passed（含非法前缀 400） |
| `make lint` | 通过 |
| `cargo fmt --all -- --check` | 干净 |
| `make check-docs` | 通过 |

## 5. 未验证项

- **性能数字未在本仓库复测**：§2 的幅度来自评估报告的 `/tmp/ipbench` 实测。本次仅做单元/对拍/语义测试，未跑 `cargo bench` 复现 ns/op。
- **生产部署验证未做**：未在真实多站点/大组场景下测量驻留内存与匹配耗时。
- DR-05（组身份协议化）、DR-06（统一容器需新增依赖边）、DR-07/08 暂缓，未实施。

## 6. 合规声明

本次仅修改上述 Rust 源文件并新增测试，未改 proto/依赖/前端/DB；未 commit/push；所有测试与 lint 真实执行通过。
