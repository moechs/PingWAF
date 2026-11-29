# PingWAF Tunnel 功能安全架构评审（只读）

- **评审对象**：`pingwaf-tunnel`（连接器 + 边缘 acceptor）、`pingwaf-proto` 的 Tunnel 消息、`pingwaf-server` 的 tunnel_policy / REST / gRPC / 迁移、agent 与 `src/pingwaf.rs` 的接线、Tunnel 相关文档与 `install.sh --mode tunnel`
- **评审方式**：只读代码审阅 + grep，不构建、不运行测试
- **评审时间**：2026-11-25 10:14–10:16 HKT
- **重要前提（请先读）**：评审期间仓库正在被并发修改（`pingwaf-tunnel/src/{registry,client/main,main}.rs`、`pingwaf-server/src/api/{tunnels,agents,sites}.rs`、`install.sh`、`docs/*` 在 10:09–10:15 之间被改动）。本报告固定的是 **10:15:32 快照**（`api/tunnels.rs` 在 10:15、`client/mod.rs` 在 10:16 又各改过一次，行号已按这两版校正；`registry.rs`/`src/pingwaf.rs` 自 10:12 起未变。若行号漂移，用 finding 里的 grep 锚点定位）。下表是快照时被引用文件的 SHA-256 前缀，若你手上的代码哈希不同，请以"findings 是否仍成立"为准重新核对行号：

```
7c00091f1716 pingwaf-tunnel/src/protocol.rs      93bde1af25fe pingwaf-tunnel/src/cert.rs
802aaeb121b6 pingwaf-tunnel/src/registry.rs      1a299a756a4a pingwaf-tunnel/src/server.rs
a84bf5c09a1a pingwaf-tunnel/src/session.rs       c0b8b4dd5a2d pingwaf-tunnel/src/verify.rs
54d094cffc7c pingwaf-tunnel/src/runtime.rs       56428ab70c4f pingwaf-tunnel/src/main.rs
b49371b457fa pingwaf-tunnel/src/client/mod.rs    211361de98ab pingwaf-tunnel/src/client/pair.rs
5ca60ca266fa pingwaf-server/src/tunnel_policy.rs 5c9c2a582538 pingwaf-server/src/api/tunnels.rs
cd5efb325c9f pingwaf-server/src/grpc/tunnel_registry.rs
8c411359e3fc pingwaf-server/src/grpc/control_plane.rs
4e9dcad0fa0c pingwaf-server/src/grpc/config.rs   9d097ce285b5 pingwaf-server/src/api/agents.rs
490fc7907b7f src/pingwaf.rs                      99e0151e2528 install.sh
```

> 评审中观察到两处已被并发修复（因此不作为 finding，但记录在案）：`registry::apply_policies` 已对 **凭据摘要变化** 关闭在线会话（`pingwaf-tunnel/src/registry.rs:390-415`，10:10 加入）；`/tunnels` 读接口已按"自己站点绑定的隧道"做可见性收敛（`pingwaf-server/src/api/tunnels.rs:525-560`，10:10 加入）。

---

## 总体结论

**需修复后上线。**

核心设计（出站连接器、边缘自签证书 + 指纹固定、只存 SHA-256、回环桥复用 pingora 全链路、严格 target 解析）方向正确，代码质量与失败关闭意识明显高于一般实现。但有 **2 个 high** 必须先处理：

1. **连接器明文凭据会发给每一个边缘**，这与文档/SECURITY.md 宣称的"明文不进数据面、被攻陷边缘学不到可重放的东西"直接矛盾；一个被攻陷的边缘可以收割它所见到的所有隧道的 bearer 凭据，并在**任意其他边缘**上冒充连接器，从而 MITM/DoS 该隧道的全部流量。这是**设计层**问题，必须先做产品决策（接受并把文档改对，或改成非对称身份）。
2. **连接器本地 `allowed_targets` 在控制面 Config 推送路径上被完全绕过**（`guard.targets = config.targets` 未做交集/规范化），而 SECURITY.md 把这个本地白名单当作"控制面目标集过宽"时的第二道防线。

其余为 medium/low：会话无空闲/心跳超时与 TCP keepalive（半开会话永不回收）、分区边缘的吊销 fail-open（摘要落在 agent 磁盘缓存）、单边缘被攻陷即可触达全部隧道目标、"一隧道一信任域"的实际边界比文档更宽、配对令牌走 argv、握手限流只按 IP 且无全局上限等。

---

## Findings 总表

| # | 级别 | 标题 | 主要证据 |
|---|---|---|---|
| F1 | **high** | 明文凭据下发到所有边缘，被攻陷边缘可冒充任意连接器 | `protocol.rs:97-106`、`client/mod.rs:372-405`、`tunnel_policy.rs:135-164` |
| F2 | **high** | `allowed_targets` 在 Config 推送路径被绕过（文档承诺的防线失效） | `client/mod.rs:607-609` vs `:407-418`、`:676-687` |
| F3 | medium | 会话无空闲/心跳超时、无 TCP keepalive，半开连接永不收敛 | `server.rs:359-420`、`protocol.rs:76-90`、`src/pingwaf.rs:931` |
| F4 | medium | 吊销/轮换依赖规则包到达；分区边缘从磁盘缓存恢复旧摘要，fail-open | `agent/cache/mod.rs:129`、`registry.rs:388-415` |
| F5 | medium | 单边缘被攻陷 = 全部隧道目标可达；"一隧道一信任域"实际范围更大 | `tunnel_policy.rs:167-190`、`client/mod.rs:407-418` |
| F6 | medium | 回环桥零认证 + 端口复用/重载滞后窗口可能串流 | `registry.rs:111-127,190-199,257-313`、`src/pingwaf.rs:2289` |
| F7 | medium | 配对令牌经 argv/环境变量传递，进 `ps` 与 shell history | `api/tunnels.rs:599-609`、`install.sh:1128-1136` |
| F8 | medium | DoS 面：握手限流仅按 IP、无全局并发上限；`TunnelControl` 无速率/空闲限制；新流静默顶替旧流 | `server.rs:122-157,500-529`、`control_plane.rs:832-966` |
| F9 | low | 拒绝码区分"隧道存在但禁用"与"未知/凭据错"，且有时序差 | `registry.rs:484-499`、`server.rs:252-265` |
| F10 | low | `status.json` 非原子写、默认 0644、含内网地址 | `main.rs:363-371` |
| F11 | low | `ON DELETE SET NULL` 让"删隧道"静默把内网源站变成直连源站 | `migration/…105:180-205`、`api/tunnels.rs:329-348` |
| F12 | low | 配对令牌兑换非原子（读后写），并发兑换产生"坏配对" | `control_plane.rs:730-820` |
| F13 | low | `tunnel_sessions` 无外键，agent 可注入任意 tunnel_id 的会话行 | `migration/…106:22-99` |
| F14 | low | `targets_by_tunnel` 与配置生成对 `https://` 前缀处理不一致，隧道池静默丢 peer | `tunnel_policy.rs:92-96` vs `src/pingwaf.rs:1199-1210` |
| F15 | low | 文档与实现偏差：`tunnel_addr` 默认值、`idle_timeout_seconds` 语义、审计缺失 | `SECURITY.md:296-297`、`docs/api.md:2285` |
| F16 | low | 边缘证书 10 年有效期 + 无强制轮换入口，"轮换"在实际部署中几乎不会发生 | `cert.rs:32-34` |

---

## F1 [high] 明文凭据下发到所有边缘，被攻陷边缘可冒充任意连接器

**证据**（锚点：`grep -n "credential: String" pingwaf-tunnel/src/protocol.rs`）

- `pingwaf-tunnel/src/protocol.rs:97-106`：`ControlFrame::Hello { credential: String, ... }`，注释写"Only ever sent inside TLS"。
- `pingwaf-tunnel/src/client/mod.rs:372-405`（`exchange_hello`）与 `:546`（控制面 hello）：连接器把**同一个长期凭据**发给每一个 ingress。
- `pingwaf-tunnel/src/client/mod.rs:211-220`：`for ingress in desired { … session_loop … }`——连接器对 CP 下发的**所有**边缘各开一条会话。
- `pingwaf-server/src/tunnel_policy.rs:135-164`：`ingress_endpoints()` 把**所有**配置了 `tunnel_ingress_addr` 且有指纹的边缘汇总成一个全局列表，`pair.rs:69-89` 与每次 `Config` 推送都原样交给每个连接器。
- `pingwaf-tunnel/src/registry.rs:503-532`：`attach_session` 对同一 `tunnel_id` 用**最新会话顶替**旧会话（旧会话收 `Drain`）。
- 反向声明（均为错误陈述）：
  - `pingwaf-server/src/models/tunnels.rs:5-6`："a compromised edge learns nothing it could present back"
  - `docs/user-guide.md:1301-1302`："the secret itself never reaches a data plane or the database"
  - `docs/zh/user-guide.md:224-225`："明文既不进数据面也不进数据库"

**为什么是问题**

设计意图是"边缘只拿摘要，所以被攻陷边缘无法伪造连接器"。但数据面鉴权是 **Hello 里的 bearer token**：边缘必须拿到明文才能做 `credential_matches`。于是：

1. 任一被攻陷的边缘 X 在连接器拨入时，直接从 Hello 读到 `(tunnel_id, credential)` 明文——**不仅是它自己服务的隧道，而是所有拨到它的隧道**，而"所有隧道都拨所有 ingress"（`tunnel_policy.rs:135-164`）。
2. X 拿着该凭据去连**任意其他边缘 Y 的公网 9443 端口**（`docs/deployment.md` 明确该端口对连接器开放）；X 是发起方，它对 Y 的证书**不做任何校验**（或被攻陷的边缘本来就掌握自己的指纹策略），TLS 建好后发 Hello → Y 校验摘要通过 → `attach_session` 顶替合法会话。
3. 此后 Y 上该隧道对应站点的全部回源流量都流向 X 的假连接器：明文 HTTP 源站可完整 MITM；`verify_cert=false` 的池可完整 MITM TLS；其余情况至少可看到全部（已过 WAF 的）请求元数据/正文、篡改、丢弃（DoS）。同时合法连接器被顶掉。

即：**"摘要下发"保护的是数据库与静态存储，不保护边缘；把边缘当作可信边界时它是自洽的，但文档把它说成了"边缘也学不到东西"，这是错误的威胁模型**。评审问题 2 的答案是：威胁模型**不成立**（按文档的说法），按"边缘可信"的说法则成立但必须显式写明。

**修复建议（可执行，按代价排序）**

1. **最低成本（必须做）**：把三处文档改成事实——"边缘在 TLS 内收到可重放的 bearer 凭据，因此被攻陷的边缘可以冒充其见过的任意连接器；边缘属于信任边界"。同时在 `SECURITY.md` 的 Tunnels 小节加一条明确的 risk acceptance，并说明缓解（边缘最小化、只让必要边缘做 ingress、边缘主机隔离）。
2. **中等成本（推荐上线前）**：把连接器身份改成**非对称**——配对时 CP 为连接器签发一对密钥（连接器私钥，边缘只拿**公钥/公钥摘要**），边缘在 yamux 建立后要求连接器对边缘 nonce 做签名验证。这样被攻陷边缘拿到的只是公钥，无法在别的边缘重放。改动面：`pair_tunnel` 返回密钥对、`TunnelConfig` 携带公钥、`Hello` 换成 `Challenge/Response`、`registry.authenticate` 换成验签。
3. **过渡缓解（可立即做）**：给凭据加**边缘维度**（`HMAC(credential, edge_id)` 或每边缘独立凭据），使一个边缘泄露的凭据在别的边缘无效；代价是轮换/配对变复杂，且 `credential_sha256` 单列要扩成 map。
4. 无论选哪条：**不要**在日志/错误里回显凭据（当前 `ControlFrame::kind()` 已做到，保持）。

---

## F2 [high] `allowed_targets` 在控制面 Config 推送路径被绕过

**证据**（锚点：`grep -n "guard.targets = config.targets" pingwaf-tunnel/src/client/mod.rs`）

- `pingwaf-tunnel/src/client/mod.rs:407-418`：hello 返回的 targets 会按 `allowed_targets` 求交（正确）。
- `pingwaf-tunnel/src/client/mod.rs:676-687`：`PolicyUpdate` 也会按 `allowed_targets` 求交（正确）。
- `pingwaf-tunnel/src/client/mod.rs:607-609`：`Config` 命令路径 **`guard.targets = config.targets;`**——既没有 `normalize_target`，也没有与 `allowed_targets` 求交。
- `pingwaf-server/src/grpc/mod.rs` 的 `notify_tunnel_connectors` / `notify_all_tunnel_connectors` 会在**每次设置变更、ingress 变更、pairing 之后**推送 `Config`；`tunnel_control` 建立时也**先推一条 Config**（`control_plane.rs:929-946`）。
- 文档承诺：`SECURITY.md:308-310` "It is intersected with the policy, never merged."；`docs/user-guide.md` 同义。

**为什么是问题**

`allowed_targets` 是操作员在连接器本地（`/etc/pingwaf/tunnel.toml`，`0600`）写下的"这台主机最多只能被要求拨这些地址"。由于 CP 在**每次连接建立时**都会先发 Config，这个本地白名单实际上只在 hello 那一瞬间生效，随后就被 CP 的全量目标列表覆盖。于是：

- 控制面被攻陷/配错、或某个 admin 把池绑到该隧道并写入任意 `10.0.0.0/8` 地址时，连接器会照拨——本地防线形同虚设。
- 与 F1 叠加：被攻陷边缘只要拿到凭据，就能让连接器拨该隧道目标集里的**任意**地址，本地 `allowed_targets` 不会拦。

这是"文档承诺的安全控制未生效"，属于必须修的 high（修复很小）。

**修复建议**

1. 在 `apply_command` 的 `Config` 分支复用同一个过滤器，抽成一个函数：

```rust
fn policy_targets(config: &ConnectorConfig, raw: Vec<String>) -> Vec<String> {
    raw.into_iter()
        .filter(|t| normalize_target(t).is_some())
        .filter(|t| config.allowed_targets.is_empty()
            || config.allowed_targets.iter().any(|a| a == t))
        .collect()
}
```

   在 hello、`PolicyUpdate`、`Config` 三处都调用它（当前三处逻辑重复且不一致，本身就是缺陷来源）。
2. 加一条回归测试：构造 `ConnectorConfig { allowed_targets: ["a:1"], .. }`，喂一个含 `b:2` 的 `Config`，断言 `state().targets == ["a:1"]`。现有 `client/mod.rs` 单测只测了 `ConnectorState::allows`，没有覆盖 `apply_command`。
3. 顺带：`Config.targets` 为空时当前是"保持旧值"，语义上是"CP 说没有目标"还是"CP 没说"？proto 无法区分。建议改成显式 `optional` 或让 CP 永远发全量（当前 `connector_config` 就是全量，所以可以简化为无条件赋值）。

---

## F3 [medium] 会话无空闲/心跳超时、无 TCP keepalive，半开连接永不收敛

**证据**（锚点：`grep -n "async fn control_loop" pingwaf-tunnel/src/server.rs` 并确认该函数内没有 `sleep`/`timeout`）

- `pingwaf-tunnel/src/protocol.rs:76-90`：`TunnelSettings { max_streams, idle_timeout_secs, heartbeat_secs }`。
- `pingwaf-tunnel/src/server.rs:359-420`：边缘 `control_loop` 只 `select!` 在 `read_frame` 与 `out_rx`，**没有任何读超时**；连接器侧 `client/mod.rs:633-687` 同样没有读超时。
- `pingwaf-tunnel/src/server.rs:425-498`：`drive_connection` 只在 shutdown/错误/EOF 时退出。
- `src/pingwaf.rs:931`：`idle_timeout_secs: settings.idle_timeout_secs.max(10)` 被写进 **pingora upstream 的 `idle_timeout`**（连接池空闲回收），与"会话存活"无关。
- 全仓库 `pingwaf-tunnel` 内没有 `set_keepalive`/`TCP_KEEP*`（grep 无命中）。
- 文档：`docs/api.md:2285` 写 "idle timeout handed to connectors"。

**为什么是问题**

连接器掉电/NAT 表项过期/中间设备静默丢包时，TCP 不会收到 FIN/RST。边缘侧会话因此**永远**保持"在线"：

- bridge 监听器一直绑着，`bridge_addr()` 继续返回端口，pingora 继续把请求拨进去 → 每个请求在 yamux 里打开一条永远等不到数据的流，直到 pingora 的上游超时（表现为长时间挂起后 5xx，而不是快速失败）。
- `registry.session_count()`、心跳上报、控制台"Connector online"全部说谎。
- 由于没有全局 TTL，一个被攻陷/恶意的连接器可以"假死"占住会话，让合法连接器顶替后仍然无法恢复（顶替会关闭旧会话，但假死方可以再顶回来，形成拉锯）。

`heartbeat_secs` 只被发送方使用（`client/mod.rs:654-659`），接收方从不校验。

**修复建议**

1. 边缘 `control_loop` 增加心跳 deadline：记录 `last_frame: Instant`，`tokio::select!` 里加 `_ = sleep(heartbeat_secs*3) => break`（用 `TunnelSettings.heartbeat_secs`，下限 5s）；超时即 `session.close(Revoked)` 并 `detach_session`。
2. 在 `TunnelAcceptor::bind`/accept 后对 `TcpStream` 设置 `set_keepalive(true)` + `TcpKeepalive::with_time(60s).with_interval(20s).with_retries(3)`（`socket2` 或 `tokio::net::TcpSocket`）。
3. 把 `idle_timeout_secs` 的语义落到**会话**（边缘侧空闲回收）而不是只落到 pingora 池；或者把它改名成 `upstream_idle_timeout_secs` 并修文档。
4. 测试：在 `data_path.rs` 里用 `tokio::io::duplex` 模拟"连接器不再发心跳"，断言边缘在 3×heartbeat 内 `session_count()==0` 且 `bridge_addr()==None`。

---

## F4 [medium] 吊销/轮换依赖规则包到达；分区边缘从磁盘缓存恢复旧摘要，fail-open

**证据**

- `pingwaf-server/src/api/tunnels.rs:356-427`（`mint_pairing`/`revoke`）：清空 `credential_sha256`、`status=pending`，随后 `notify_all_config_changed`。
- `pingwaf-server/src/tunnel_policy.rs:186`：`enabled = settings.enabled && row.status != DISABLED` —— `pending` 仍算 enabled，所以"吊销"完全依赖 **摘要从 X 变成空** 这一差异被边缘感知。
- `pingwaf-tunnel/src/registry.rs:390-415`：摘要变化 → 关闭在线会话（10:10 已修复，正确）。
- `pingwaf-agent/src/cache/mod.rs:129`（`pub tunnels: Arc<Vec<TunnelConfig>>`）与 `:1922`（`updated.tunnels = …`）：隧道策略（含 `credential_sha256`）随 `CachedRules` **落盘**（`sites.json`）。
- `SECURITY.md:304-307`："every edge refuses the session within one rule-bundle reload (≤5s)"。

**为什么是问题**

- 在线且能连上 CP 的边缘：吊销后 ≤5s 内关闭会话（`RELOAD_POLL_INTERVAL = 5s`，`src/pingwaf.rs:2289`）——**这一点现在成立**。
- 但边缘与 CP 分区时，`sites.json` 里的旧摘要仍会被加载，`enabled=true` 依旧，于是**已吊销的凭据在分区边缘上继续可用，且没有上限**（直到 CP 恢复并推送）。连接器的 `Drain/Revoked` 只对诚实连接器有效，而吊销要防的正是"不诚实/已丢失"的连接器。
- 同样地：`TunnelControl` 侧 `pair_tunnel`/`tunnel_control` 只校验 DB 当前摘要，边缘侧没有"摘要版本/过期时间"概念，无法区分"当前策略"与"缓存策略"。

**修复建议**

1. 在 `TunnelConfig` 增加 `credential_expires_at`（或 `policy_issued_at` + `max_staleness`），边缘在 `accepts()` 时拒绝超过 `now - max_staleness` 的策略；连接器在 hello 时也校验边缘的策略版本（`HelloOk.policy_version` 已存在但未被使用）。
2. 给会话加**绝对 TTL**（如 24h）与"必须周期性重新鉴权"（连接器每 N 分钟重新发一次 Hello/Challenge），使分区边缘最多只能延长一个周期。
3. 在 `SECURITY.md` 的 Tunnels 小节明确写出："吊销的收敛时间 = 规则包到达时间；分区边缘按 fail-open 继续接受旧凭据，若不可接受请设置全局 fail-closed / 缩短会话 TTL"。
4. 测试：单测 `RuleCache::load_from_disk` + `apply_tunnel_policies`，断言分区场景下策略确实来自缓存（把这一行为钉成显式契约）。

---

## F5 [medium] 单边缘被攻陷 = 全部隧道目标可达；"一隧道一信任域"实际范围更大

**证据**

- `pingwaf-server/src/tunnel_policy.rs:167-190`：`bundle_tunnels()` 把**所有**隧道的 `targets`（内网 `host:port`）与摘要放进**每一个**站点的 bundle；`grpc/config.rs:1828-1830` 每个 bundle 都带全量。
- `pingwaf-tunnel/src/client/mod.rs:407-418`：连接器校验 target 时用的是**CP 全量目标列表**，不是"这条边缘上真的有 bridge 的目标"。
- `pingwaf-tunnel/src/registry.rs:565-591`：边缘侧只为**自己配置里引用到的** `(tunnel,target)` 建 bridge——这一层是对的；但连接器侧不做同样收敛。
- `SECURITY.md:311-313` 只写了"every edge that **serves a site bound to** a tunnel can ask for any of that tunnel's targets"。

**为什么是问题**

实际边界比文档更宽：**任何一个持有该隧道会话的边缘**（哪怕它上面没有任何站点绑定该隧道）都可以在数据流前导里写该隧道目标列表中的**任意** target，连接器会照拨。叠加 F1（凭据可被收割），一个被攻陷的边缘就能拿到**所有**隧道的凭据，并对**所有**隧道做内网端口连接（目标受 CP 列表限制，但列表就是所有绑定池的地址）。文档的"一隧道一信任域"应该升级为"**一隧道 = 所有边缘共享的信任域**"。

**修复建议**

1. 把 `TunnelConfig.targets` 拆成"该边缘可请求的目标"：CP 在构建每个 agent 的 bundle 时，只下发**该边缘可见站点**所绑定的池的 peer 地址（`agent_visible_site_ids` 已有现成机制，`grpc/mod.rs` 的 `push_visible_bundle` 就是按可见站点构造的）。这样边缘即使被攻陷，能请求的目标也被限制在自己服务的站点范围内。
2. 连接器侧再加一道：边缘在数据流前导里带上 `tunnel_id`，连接器校验 `tunnel_id` 与 Hello 时的一致（当前前导只有 target，见 `protocol.rs:300-343`）。
3. 文档把 trust-domain 边界改准确，并给出"按网段拆隧道"以外的第二选项（按边缘可见性收敛）。

---

## F6 [medium] 回环桥零认证 + 端口复用/重载滞后窗口可能串流

**证据**

- `pingwaf-tunnel/src/registry.rs:111-127`：`std::net::TcpListener::bind(("127.0.0.1", 0))`，仅回环（好）。
- `pingwaf-tunnel/src/registry.rs:257-313`：`forward()` 对本地连接**不做任何身份校验**，直接 `session.open_stream()` + 写 target 前导。
- `pingwaf-tunnel/src/registry.rs:190-199`：`stop_loop` 直接 `abort` 任务并释放端口；`detach` 后端口回到内核池。
- `src/pingwaf.rs:2289`：配置重载轮询 5s；`convert_cached_rules` 在重载时才重新读 `bridge_addr`（`src/pingwaf.rs:1199-1210`）。

**为什么是问题**

1. **本地任意进程可达**：这是设计已承认的风险（`SECURITY.md:314-316`），代码与文档一致，因此本身不算 finding；但要注意它意味着"边缘主机上的任何 SSRF/低权限进程 = 该边缘所有隧道目标的 TCP 直通"，且端口可通过 `/proc/net/tcp` 枚举。建议在文档里补一句"边缘主机不得运行任何不可信工作负载，包括共享 network namespace 的容器"。
2. **端口复用窗口（低概率但后果严重）**：会话断开 → bridge detach → 端口释放；若另一条隧道的 bridge 在下一次 5s 重载前恰好复用了同一端口，旧配置里的站点会把请求**打到另一条隧道的 target**。Linux 临时端口分配通常不会立刻复用，但这不是保证。修复成本很低：bridge 在 detach 后**保持监听但不接受**（fail-closed），或让 `bridge.addr()` 返回一个 generation，配置里带上 generation 并在 `forward` 校验。

**修复建议**

1. 在 `forward` 里校验 `session.tunnel_id` 与该 bridge 的 `tunnel_id` 一致（结构上已绑定，但显式断言能防未来重构）。
2. detach 时不要立刻释放端口：保留 listener，accept 后直接 `shutdown`（或返回 502），直到该 `(tunnel,target)` 从策略中彻底移除；这样端口不会在配置仍引用它时被别的 bridge 抢走。
3. 文档补充"边缘主机 = 信任边界"的完整含义（含容器/共享 netns）。

---

## F7 [medium] 配对令牌经 argv/环境变量传递，进 `ps` 与 shell history

**证据**

- `pingwaf-server/src/api/tunnels.rs:599-609`：`pairing_command` 生成 `curl … | sudo bash -s -- --mode tunnel … --token <token>`。
- `install.sh:1128-1136`：`$cmd "${INSTALL_DIR}/${BINARY_NAME}" pair --config … --token "$TUNNEL_TOKEN" …`。
- `pingwaf-tunnel/src/main.rs:49-51`：`--token` 也可来自 `PINGWAF_TUNNEL_TOKEN`。

**为什么是问题**

令牌是"一次性 + 30min TTL"，但它的生命周期内足以被同机其他用户通过 `ps`/`/proc/*/cmdline` 读到（安装脚本以 root 运行，`ps` 默认对所有用户可见），并出现在操作员 shell history 与控制台审计里。拿到令牌的人可以**先于**合法连接器兑换，得到一个可用的长期凭据（并让合法连接器拿到一个失效凭据）。

**修复建议**

1. `pair` 子命令支持 `--token-file <path>` 与 `--token-stdin`（`read -r`），`install.sh` 改用 stdin 或 `install -m600` 临时文件；控制台生成的命令改成 `--token-file` 或 `read -s` 交互输入。
2. 令牌兑换时绑定请求的 `hostname`/首次使用时间并记录审计；兑换成功后**立即**把令牌从 DB 删除（当前已是 `None`，保持）。
3. 文档明确"令牌等同凭据，勿粘贴到共享终端"。

---

## F8 [medium] DoS 面：限流维度、`TunnelControl` 资源上限、静默顶替

**证据**

- `pingwaf-tunnel/src/server.rs:122-157`：每 accept 一个连接就 `tokio::spawn(handshake)`，限流在 spawn 前（好），但**只按 peer IP**，且**没有全局并发握手上限**。
- `pingwaf-tunnel/src/server.rs:500-529`：`HandshakeLimiter` 固定窗口 30/60s/IP；NAT 后多个连接器共享同一 IP 会互相挤占；连接器断线重连 backoff 最小 1s（`client/mod.rs:44-45,220-223`），自愈循环本身就可能打满自己的窗口。
- `pingwaf-server/src/grpc/control_plane.rs:832-966`：`tunnel_control` **没有**速率限制（对比 `pair_tunnel` 有 `consume_agent_registration`，`control_plane.rs:734-743`），也没有服务端空闲超时；`inbound.next()` 可以永久挂起。
- `pingwaf-server/src/grpc/tunnel_registry.rs:50-67`：`register` 静默顶替同一 `tunnel_id` 的旧流；旧流不会被通知，只是再也收不到命令（其边缘会话仍然活着，靠规则包收敛）。

**为什么是问题**

- 一个知道 `tunnel_id`（UUIDv4，不易猜，但被攻陷边缘知道全部）的攻击者可以对 `TunnelControl` 做无成本 gRPC 调用（每次一次 DB 主键查询 + SHA-256），并可用一条"连上就沉默"的流把合法连接器的命令通道顶掉 → 合法连接器收不到 `Revoked/Config`，只能靠边缘侧收敛。
- 大量源 IP 的分布式握手洪泛不受全局上限约束（每 IP 30/min，但 IP 数不限），每个握手最多占 20s（TLS 10s + Hello 10s）。
- 连接器侧的 1s 重连在"边缘 Drain 后立即重连"场景下会放大成重连风暴（`client/mod.rs:235-253`）。

**修复建议**

1. `TunnelAcceptor` 加全局并发握手信号量（如 256）与每 IP 的**并发**（而非仅窗口）上限；`HandshakeLimiter` 增加全局令牌桶。
2. `tunnel_control` 加与 `pair_tunnel` 同级的 `consume_*` 限流；给服务端 `inbound.next()` 加 `tokio::time::timeout(heartbeat*3)`，超时即结束流。
3. 被顶替的旧流主动 `send` 一条 `Drain`（需要把 `Connection` 的 sender 保留在 register 返回值里），避免"静默失联"。
4. 连接器 `session_loop` 在收到 `Drain` 时使用 `grace_secs` 或指数退避（当前 `Ok(())` 分支把 backoff 重置为 1s）。

---

## F9 [low] 拒绝码区分"隧道存在但禁用"与"未知/凭据错"，且有时序差

**证据**

- `pingwaf-tunnel/src/registry.rs:484-499`：未知隧道 → `Unauthenticated`；已知但禁用 → `TunnelDisabled`；凭据错 → `Unauthenticated`。
- `pingwaf-tunnel/src/server.rs:252-265`：两种错误对应不同 message（"this tunnel is disabled" vs "the tunnel credential was not accepted"）。
- 时序：未知隧道在 `policy()` 命中失败后立即返回，已知隧道要做一次 SHA-256（`protocol.rs:170-176`）。

**为什么是问题**

能连到 9443 的攻击者可以用"隧道是否存在/是否被禁用"做枚举 oracle。`tunnel_id` 是 UUIDv4（不可猜），因此实际影响很低；但"禁用"与"未知"的区分对攻击者有价值（确认目标存在），且与 `pair_tunnel` 刻意统一错误的做法不一致（`control_plane.rs:762-768` 有"Same reply whether the token never existed or was already redeemed"的好注释）。

**修复建议**：对未认证调用统一返回 `Unauthenticated` + 固定 message；把 `TunnelDisabled` 只保留给"凭据正确但被禁用"的情形（即先验凭据、再判 enabled），并把 SHA-256 提前到查找之前，消除时序差。

---

## F10 [low] `status.json` 非原子写、默认 0644、含内网地址

**证据**：`pingwaf-tunnel/src/main.rs:363-371`（`std::fs::write`，无 temp+fsync+rename，无 `mode(0o600)`），默认路径 `/var/lib/pingwaf/tunnel/status.json`（`:40-46`），内容含 `targets`（内网 `host:port`）与 `sessions`。

**为什么是问题**：同一 crate 的 `cert.rs:205-234` 明确要求"temp + fsync + rename"，这里退回普通写；文件权限取决于 umask（通常 0644），在多用户主机上泄露内网拓扑。写入失败被静默忽略（设计如此，可接受），但截断的 JSON 会让 `status` 显示 "unreadable"。

**修复建议**：复用 `cert::write_atomic`（提到 `pub(crate)`）并传 `private=true`；或至少 `OpenOptions::mode(0o600)` + 临时文件 rename。

---

## F11 [low] `ON DELETE SET NULL` 让"删隧道"静默把内网源站变成直连源站

**证据**：`pingwaf-server/src/migration/m20240101_000105_tunnel_connectors.rs:180-205`（FK `on_delete(SetNull)`）；`pingwaf-server/src/api/tunnels.rs:329-348`（`remove` 不检查是否仍被池引用）；`docs/user-guide.md:1276` 把它写成特性（"bound pools fall back to direct origins"）。

**为什么是问题**：删除隧道后，池的 peer 地址（通常是 `10.0.0.5:8080` 这类内网地址）会被边缘**直接拨号**。若边缘恰好能路由到该网段（同 VPC / 扁平网络），流量会绕过隧道直连源站——安全上语义从"经连接器"变成"边缘直连"，且没有任何提示。这也是一个容易误操作的 foot-gun（删隧道本意是断开，不是切换路径）。

**修复建议**：`remove` 前检查 `site_upstream_pools.tunnel_id = ?` 的引用数，有引用则要求 `?force=true` 或先解绑；或把 FK 改成 `RESTRICT`，让操作员显式解绑（解绑时 UI 提示"这些池将变成直连源站"）。至少要在 API 响应/审计里记录受影响的池。

---

## F12 [low] 配对令牌兑换非原子（读后写），并发兑换产生"坏配对"

**证据**：`pingwaf-server/src/grpc/control_plane.rs:730-820`：`find(...PairingTokenHash.eq(hash))` → 生成凭据 → `active.update()`；没有 `UPDATE … WHERE pairing_token_hash = ? RETURNING` 或事务/CAS。

**为什么是问题**：同一令牌并发两次兑换，两边都成功读到行、都生成凭据、后写覆盖先写；先返回的凭据立即失效，操作员看到"配对成功"但连接器连不上。不是提权（攻击者拿到令牌本来就能兑换），但会造成难以诊断的运维故障，也会让"单次使用"的承诺在并发下变成"两次尝试、一次成功"。

**修复建议**：用 `UPDATE tunnel_connectors SET credential_sha256=?, pairing_token_hash=NULL … WHERE id=? AND pairing_token_hash=?` 并检查 `rows_affected == 1`，否则返回 `unauthenticated`；或在一个事务里 `SELECT … FOR UPDATE`。

---

## F13 [low] `tunnel_sessions` 无外键，agent 可注入任意 `tunnel_id` 的会话行

**证据**：`pingwaf-server/src/migration/m20240101_000106_tunnel_sessions.rs:22-99`（`tunnel_id`/`agent_id` 均无 FK）；`pingwaf-server/src/grpc/control_plane.rs:3659-3725`（`persist_tunnel_state` 解析 UUID 后直接插入，不校验隧道是否存在）。

**为什么是问题**：agent 上报的会话列表是"报告"，但控制台把它当作"该隧道当前由哪些边缘承载"展示。一个被攻陷/出错的 agent 可以为任意 `tunnel_id` 插入会话行（只要 UUID 合法），误导操作员；隧道删除后这些行也不会级联清理（要等该 agent 下次心跳）。影响仅展示层，故 low。

**修复建议**：给 `tunnel_sessions.tunnel_id` 加 FK（`ON DELETE CASCADE`），插入前 `find_by_id` 校验；或至少过滤掉不存在的 tunnel_id。

---

## F14 [low] `targets_by_tunnel` 与配置生成对 `https://` 前缀处理不一致

**证据**：`pingwaf-server/src/tunnel_policy.rs:92-96` 直接 `normalize_target(&peer.address)`（含 `/` 的 `https://…` 会被拒绝并**静默丢弃**）；`src/pingwaf.rs:1199-1204` 在配置生成时先 `strip_prefix("https://")`/`"http://"` 再查 bridge。

**为什么是问题**：直连源站允许写 `https://10.0.0.5:443`；把它绑到隧道后，CP 侧 target 列表里没有这个地址（被 `normalize_target` 拒绝），而边缘侧会剥掉 scheme 去查 bridge → 永远 `None` → 池被整体 `continue` 跳过 → 站点 503，且日志只有一条 debug。功能问题，但表现为"配置了却静默不生效"，安全上属于 fail-closed（可接受）。

**修复建议**：抽一个 `peer_target(address)` 同时做 scheme 剥离 + `normalize_target`，`targets_by_tunnel` 与 `convert_cached_rules` 共用；对无法规范化的 peer 打 `warn` 并在控制台标记。

---

## F15 [low] 文档与实现偏差

| 文档 | 声称 | 实现 | 证据 |
|---|---|---|---|
| `SECURITY.md:296-297` | `agent.tunnel_addr` **default `0.0.0.0:9443`** | 默认 **空 = 关闭**（CLI `default_value = ""`，`AgentConfig::default().tunnel_addr = None`） | `src/cli.rs:243-247`、`pingwaf-agent/src/config/mod.rs:86-90`、`pingwaf.toml` 注释 |
| `docs/api.md:2285` | `idle_timeout_seconds` = "idle timeout handed to connectors" | 仅被写进 pingora upstream `idle_timeout`，连接器/边缘都不拿它做会话存活 | `src/pingwaf.rs:931` |
| `docs/user-guide.md:1301-1302` | 明文凭据不进数据面 | 明文进每个边缘（F1） | `protocol.rs:97-106` |
| `docs/user-guide.md:1274-1275` | Revoke/Re-pair "disconnects the running connector" | 边缘侧现在会在摘要变化时关会话（10:10 修复），但分区边缘例外（F4） | `registry.rs:388-415` |
| `SECURITY.md:308-310` | `allowed_targets` "intersected with the policy, never merged" | Config 推送路径绕过（F2） | `client/mod.rs:607-609` |
| `SECURITY.md:304-307` | 吊销后 "every edge refuses the session within one rule-bundle reload (≤5s)" | 在线边缘成立；分区边缘 fail-open（F4） | `agent/cache/mod.rs:129` |

**修复建议**：以上六处按实现改；其中 F1/F2 的文档修正必须与代码修复同批发布，否则会误导部署方。

**审计日志**：`api/tunnels.rs` 的创建/更新/删除/配对/吊销只有 `tracing::info!(actor = …)`（`:240, :316, :348, :388, :422`），没有持久化审计表（仓库内也没有通用 admin 审计表，只有 `login_history`）。这不是 Tunnel 独有，但对"配对/吊销"这类凭据操作，建议至少把事件写入一个 `audit_events` 表（actor、action、tunnel_id、source IP、时间），否则事后无法回答"谁在什么时候给哪条隧道发了新凭据"。

---

## F16 [low] 边缘证书 10 年有效期 + 无强制轮换入口

**证据**：`pingwaf-tunnel/src/cert.rs:32-34`（`VALIDITY_DAYS = 3650`、`RENEW_BEFORE_DAYS = 30`）；`load_or_generate` 只在"距到期 <30 天"时重签（`:53-78`）；没有任何 API/CLI 触发轮换。

**为什么是问题**：文档把"rotates"讲成常规操作，但实际 10 年内不会自动轮换；边缘私钥一旦泄露（例如 `key.pem` 被读走），指纹固定会一直信任它，除非手工删文件——而手工删文件后，CP 要等下一次心跳才更新指纹，这期间连接器全部 fail-closed（可用性风险）。这是"轮换故事"与实现不匹配，不是直接漏洞。

**修复建议**：把有效期降到 90–180 天（指纹固定场景下轮换成本只是"CP 更新 + 连接器重连"）；加 `POST /agents/{id}/tunnel-certificate/rotate`（删除文件 + 触发 listener 重启）并同步更新指纹；或至少在文档里写清"轮换 = 删除 `<cache_dir>/tunnel/{cert,key}.pem` 并重启 agent"。

---

## 逐条回答评审问题

### 1. 配对令牌与凭据生命周期

- 单次使用：`pair_tunnel` 成功后把 `pairing_token_hash` 置空（`control_plane.rs:791-793`），DB 层 `pairing_token_hash` 唯一（`migration/…105:52-57`）——**成立**，但**非原子**（F12）。
- TTL：`pairing_token_expires_at`，`unwrap_or(true)` 视为过期（`control_plane.rs:770-781`）——fail-closed，**正确**；TTL 被 clamp 到 60s–24h（`tunnels.rs:585`、`models/tunnels.rs:94-95`）。
- 轮换/吊销时序：CP 侧即时（清摘要 + 推规则包 + 推 `Revoked`）；边缘侧 ≤5s 关闭在线会话（10:10 修复）——**在线路径成立**；分区路径 fail-open（F4）。
- 竞态：令牌兑换读后写（F12）；`mint_pairing` 并发时后写覆盖先写，旧令牌失效（可接受）。
- 重放：令牌一次性，摘要唯一，**无重放**。
- 枚举/时序：`pair_tunnel` 对"不存在/已兑换"统一 `INVALID_CREDENTIALS`（好），但"过期"给了不同 message（可接受，持有者本来就有令牌）；**边缘侧**的 `TunnelDisabled` 与 `Unauthenticated` 可区分 + 有时序差（F9）。
- 失败路径是否泄露"隧道是否存在"：**是**（F9），但 `tunnel_id` 不可猜，影响低。

### 2. 摘要随 RuleBundle 下发到所有边缘

- 威胁模型**不成立**（按文档措辞）：明文凭据到边缘（F1），被攻陷边缘可以冒充连接器；摘要本身不能反推明文（256-bit 随机），但它是"离线确认 oracle"（拿到候选凭据即可验证），且被攻陷边缘会看到**全部**隧道的摘要与目标（F5）。
- 与"边缘无 DB、无 JWT 密钥"的约束**一致**（边缘确实不需要 DB/JWT），但与"边缘学不到可重放凭据"**不一致**。
- 建议：改文档 + 显式 risk acceptance，或改成非对称身份（F1 修复建议）。

### 3. TLS 指纹固定（verify.rs）

- 跳过链验证是**设计所需**（自签 + 固定叶子），指纹即身份；空/畸形指纹列表直接报错（`verify.rs:41-62`），**不会**退化成"接受一切"——正确。
- 过期校验存在（`verify.rs:87-94`），且测试覆盖（`:210-231`）；**未校验 not_before**（时钟超前的主机会接受"尚未生效"的证书，影响低）；未校验 EKU/KeyUsage（固定叶子下无意义）。
- ALPN 已设（`verify.rs:157`），协议版本用 rustls safe default（TLS1.2+1.3，ring 的套件都是 ECDHE，PFS 可接受）；建议显式限制到 TLS1.3 或至少记录"允许 1.2"的理由。
- 轮换窗口：连接器侧**fail-closed**（无指纹即 `bail!`，`client/mod.rs:271-276`；指纹不匹配即 TLS 失败）——**正确**；但边缘 10 年有效期使轮换几乎不发生（F16）。
- 边缘私钥落盘：`cert.rs:147-153` 走 `write_atomic`，key `0600`（`:205-234`），目录 `create_dir_all` 默认权限；`rename` 后**未 fsync 父目录**（崩溃时可能丢 rename，但最坏是重新生成，可接受）。**总体良好**。

### 4. 回环桥接

- 仅 `127.0.0.1`（`registry.rs:111`）——**正确**。
- 边缘主机本地进程可达且**无认证**（F6）——文档已承认，属信任边界假设。
- 端口分配/重绑定：`bind(127.0.0.1:0)` + detach 释放；存在 5s 重载滞后下的复用窗口（F6）。
- SSRF 式横向：某站点 A 的边缘**不能**让连接器拨站点 B 的 target（`bridge_addr` 要求 `policy.targets.contains(target)`，且 bridge 按 `(tunnel,target)` 绑定）——**这一层正确**。但"同一隧道内的所有目标对所有边缘可见"（F5）。池绑定（`sites.rs:616-643` 的 `resolve_pool_tunnel`）现在要求调用者是 admin（10:15 加入，`sites.rs:624-628`）且隧道必须存在，没有"隧道归属"概念——隧道本身就是部署级对象，因此不构成越权；但 admin 误配即可让连接器拨任意内网地址，且 UI 不会提示。
- 连接器 allowlist 与 CP 目标集求交：hello/PolicyUpdate 正确，**Config 路径错误**（F2）。

### 5. DoS/滥用

- 握手限流：按 IP 30/60s（`server.rs:43-44,500-529`），有；但**无全局并发/速率上限**，每 IP 可占 20s（F8）。
- 单会话/单目标并发：`max_streams`（默认 256，边缘与连接器各自 enforce，`session.rs:115-139`、`client/mod.rs:423-441`）；`OPEN_QUEUE=1024`、`CONTROL_QUEUE=64`（`server.rs:46-48`）——**有界**。
- 控制帧大小：4 字节长度 + 64KiB 上限，读前校验（`protocol.rs:280-298`）——**正确**；数据流前导 2 字节 + 255 上限（`:322-343`）——**正确**。
- 配对 RPC 限流：有（`consume_agent_registration`，`control_plane.rs:734-743`）。
- 慢速攻击：TLS 10s、Hello 10s 超时（`server.rs:38-41`）——有；但**已建立会话**无读超时（F3）。
- `TunnelControl` 长连接资源上限：16 槽命令通道（`tunnel_registry.rs:22`）+ 每流一个 task；**无速率限制、无空闲超时**（F8）。

### 6. 数据面鉴权边界

- TLS 之后才鉴权：可接受（凭据在 TLS 内，边缘只需保密性；ALPN 已挡掉非隧道客户端）。但它意味着**任何能连 9443 的人都能完成 TLS**，鉴权前成本是一次握手——由 F8 的限流兜底。若要更强，应在 TLS 层做 mTLS（与 F1 的非对称身份方案天然一致）。
- 未配对隧道：`accepts()` 要求摘要非空（`registry.rs:49-58`）——**拒绝**，正确。
- 禁用隧道：握手拒绝（`registry.rs:492-494`）+ 规则包变化关闭在线会话（`registry.rs:393-401`）——**正确**。
- 撤销后在线会话收敛：10:10 之后 ≤5s（摘要变化 → `to_close`），代码证据 `registry.rs:388-415` + `RELOAD_POLL_INTERVAL=5s`（`src/pingwaf.rs:2289`）+ `notify_all_config_changed` 即时推送。**结论：说法成立，但仅限能连上 CP 的边缘**（F4）。

### 7. 控制面 API

- 权限：`create/update/delete/pairing/revoke` 均 `require_write`（= admin，`api/common.rs:270-282`）；`/settings/tunnel` 为 `require_admin`——**一致**。
- 跨租户可见性：读接口已收敛为"自己站点绑定的隧道"（`tunnels.rs:525-560`，10:10 修复），admin 全见——与 `agents::list` 的模型**一致**。
- 隧道是**部署级**对象（无 `user_id` 归属，只有 `created_by`），与 sites/agents 的 owner 隔离模型不同——这是有意的（一条隧道可服务多个站点），但 `targets` 暴露内网地址，已由可见性收敛缓解；`created_by` 未用于任何授权判断。
- 审计：只有 tracing，无持久化审计（F15 末段）。

### 8. 数据库/备份

- `credential_sha256` / `pairing_token_hash` 被标记为 `secrets`（`config_catalog.rs:302-306`）→ 未加密快照里**整列删除**，加密备份里才包含；`config_restore::merge_row` 在字段缺失时**保留 live 值**（`config_restore.rs:257-300`）——**设计正确**，不会因为回滚把摘要清空。
- 是否应视作 secret：**应当**（它们是凭据材料的等价物：可用于离线确认，且摘要泄露 + 凭据泄露的组合可直接冒用）；当前处理正确。
- 迁移可逆：`000105`/`000106` 都有 `down`（删列/删表）；`000105.down` 会丢 `tunnel_id` 绑定（可接受）。
- `ON DELETE SET NULL`：见 F11。

### 9. 文档与实现偏差

见 F15 表格。核心结论：**SECURITY.md 关于"边缘学不到可重放凭据""allowed_targets 求交""≤5s 吊销"的三条保证，只有第二条在代码上完全不成立、第三条有条件成立、第一条完全不成立**。这些是安全承诺，必须与代码同步修正。

---

## 已做得好（建议保持）

1. **凭据只存摘要**（`tunnel_policy.rs:39-48`、`models/tunnels.rs`），DB 唯一约束（`migration/…105:52-66`），日志从不打印凭据（`protocol.rs:140-154` 的 `kind()`）。
2. **恒定时间比较**（`protocol.rs:170-193`），空/畸形摘要一律不匹配——fail-closed。
3. **边缘证书**：自签 + 本地生成、key `0600`、temp+fsync+rename（`cert.rs:147-234`）、过期校验、空指纹列表拒绝（`verify.rs:41-62`）。
4. **目标解析严格**：拒绝 scheme/path/userinfo/空白/控制字符/0 端口/裸 IPv6（`protocol.rs:202-255`），并有正反用例测试（`:359-394`）。
5. **回环桥仅 127.0.0.1**，且无会话时池无 upstream（`registry.rs:14-16` 的设计意图 + `src/pingwaf.rs:1206-1219`），使健康检查/503 反映真实状态。
6. **帧/流有界**：64KiB 控制帧、255B target、`max_streams`、`OPEN_QUEUE`、`CONTROL_QUEUE`、15s open-stream 超时。
7. **配对**：TTL fail-closed、按 IP 限流、未知/已兑换统一错误、成功后立即清 token 并推送新配置（`control_plane.rs:730-820`）。
8. **会话注册**：generation 防"旧流注销新流"（`tunnel_registry.rs:24-78`）；边缘按 `(tunnel,target)` 绑定 bridge，`bridge_addr` 三重校验（存在/启用/目标在列）。
9. **测试**：`data_path.rs` 覆盖真实 TLS 指纹、双向 yamux、多路复用、错误凭据不顶替、禁用隧道拒绝；`tunnelContract.test.ts` 钉住"paired/enabled/connected 三态"；`scripts/tunnel-smoke.sh` 覆盖 WAF 仍生效与连接器断开快速失败。
10. **配置备份**：secrets 列处理 + restore 保留 live 值，避免了"回滚清空凭据"的经典坑。

---

## 无法从代码确认的假设

1. **边缘主机是否被完全信任**：`SECURITY.md:314-316` 说"the edge host is trusted"，但 F1 的威胁模型又假设"边缘可能被攻陷"。这两个假设互斥，需要产品明确：若边缘可信 → F1 降级为"文档修正 + risk acceptance"；若边缘不可信 → 必须改成非对称身份（F1 建议 2）。
2. **9443 的网络暴露面**：代码只 `bind`，不设 ACL；文档建议只对连接器网段开放。实际部署是否如此，代码无法确认。
3. **CP gRPC 9090 的网络 ACL / mTLS**：`pair_tunnel`/`tunnel_control` 在应用层是匿名/凭据鉴权，若 9090 暴露在公网，F8 的放大效应更大。
4. **备份加密密钥与 PostgreSQL 访问控制**：`config_catalog` 只负责"标记 secret"，实际加密/密钥管理在 `config_backup_crypto` 与部署侧。
5. **`agent_server_url` 的 Host 头信任**：`api/agents.rs:389-412` 用请求的 `Host` 生成配对命令里的 `--server-url`；反向代理是否校验 Host 未知（若可注入，操作员会对着攻击者的 CP 配对，令牌被截获）。这是低概率但值得确认的点。
6. **pingora 对 upstream 地址变化的 reload 语义**：我只审了配置生成（`src/pingwaf.rs`），未验证 pingora 在 `upstream` 集合变化时是否彻底替换旧连接池；F6 的"5s 窗口"结论依赖"旧配置仍指向旧端口"。
7. **多边缘共享同一 ingress 地址（LB）**：`ingress_endpoints` 按地址聚合多指纹（`tunnel_policy.rs:150-153`），代码支持；实际拓扑未知。
8. **是否单租户**：仓库有 `admin/auditor/viewer` 三种角色且站点按 owner 隔离，但隧道是部署级；"多租户 SaaS"下每条隧道是否允许跨租户复用，需要产品定义（当前 admin 可任意绑定）。

---

## 建议的修复顺序

1. **F2**（改 5 行 + 一条测试）——立刻。
2. **F1 文档修正 + risk acceptance**（当天）——若决定改非对称身份，单独立项（涉及 proto/配对/边缘鉴权，工作量约 2–3 天）。
3. **F3 + F4**（会话存活与分区 fail-open）——上线前必须，涉及 `server.rs`/`session.rs`/proto 的 `policy_version`/`credential_expires_at`。
4. **F5**（按边缘可见性收敛 targets）——与 F1 的非对称身份可同批。
5. **F7/F8/F9/F10**（令牌传递、限流、错误码、状态文件）——上线前一周内。
6. **F11–F16**（语义与文档）——随版本迭代。