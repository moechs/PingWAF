# Tunnel 功能后端代码正确性评审（只读）

- **评审对象**：`pingwaf-tunnel`（edge 侧 + connector 侧）、`src/pingwaf.rs` 的 tunnel 翻译、`pingwaf-agent` 缓存、`pingwaf-server` 的 tunnel 策略/gRPC/模型/迁移。
- **快照**：工作区 `HEAD=408ceb2e`，`pingwaf-tunnel/` 尚未纳入 git（`?? pingwaf-tunnel/`）。**评审期间实现方仍在并行改动**（`registry.rs` 10:10、`client/mod.rs` 10:12/10:18、`server.rs` 10:16、`grpc/control_plane.rs` 10:17 都被改过）。本报告的行号以 **10:20 HKT 的文件内容** 为准；每条 finding 同时给出函数名，若行号已漂移请以函数名为锚。评审期间已被实现方补上的四处，见文末"评审期间已被修复"一节。
- **命令**：
  - 10:10 —— `cargo check -p pingwaf-tunnel --lib` → 通过（0.6s，仅有仓库既有的 `src/main.rs` 多 bin 警告）；`cargo test -p pingwaf-tunnel --lib` → **29 passed / 0 failed**（0.02s）。
  - 10:20（实现方又改过 `registry.rs` 之后）—— `cargo test -p pingwaf-tunnel --lib` → **28 passed / 1 failed**：
    `registry::tests::authentication_requires_the_right_credential_and_an_enabled_tunnel` 在 `registry.rs:755` 失败（`left: Some(Unauthenticated)`, `right: Some(TunnelDisabled)`）。见 finding 21。**当前树不是绿的。**
- **标记**：`[确认]` = 已读到证据链；`[推断]` = 依赖运行期行为、未构造复现。

---

## 总体结论

协议设计、凭据模型（只存 digest、常量时间比较）、目标校验、`Compat` 方向、`oneshot` 首流交接、`open_tx` 提前 drop 终止 driver 这些"骨架"是对的；`cargo check` 干净（10:20 复跑仍通过），但 `cargo test` 在实现方最后一次改动后已从 29/29 变成 28/29（finding 21）。

但**会话生命周期与配置分发两条主线上各有一个会打断正常业务的缺陷**：

1. 连接器重连时，旧会话退出会无条件拆掉**新会话**的 bridge，导致每次重连后 5–10s 该 tunnel 池无上游（finding 1）；
2. `update_from_site_config`（注册首包/全量重载）完全不写 `tunnels`，新节点在收到下一次 per-site bundle 之前 tunnel 策略为空，连接器会被 `Unauthenticated` 拒绝（finding 2）。

此外"边缘不强制心跳超时"（finding 3）会让半开连接把流量长期打进死隧道，直接抵消了"无会话即无上游"的设计意图 —— 这一条在评审期间已被实现方补上（`server.rs:522` `session_liveness_secs` + `control_loop` 的 `timeout`），只剩一个计时器语义的细节（finding 3 保留为 P2 残留）。这三条建议在合入前修掉；其余为可靠性/一致性/性能问题。

---

## 按严重度索引

| 级别 | # | 一句话 | 位置 |
|---|---|---|---|
| P0 | 1 | 旧会话退出时拆掉新会话的 bridge，重连后 5–10s 无上游 | `registry.rs:535-558` |
| P0 | 2 | `update_from_site_config` 不写 `tunnels`，注册首包丢策略且不自愈 | `cache/mod.rs:2072-2100` |
| P1 | 21 | **当前树测试失败**：disabled tunnel 的 `ErrorCode` 与测试/`server.rs` 不一致 | `registry.rs:498-502` |
| P1 | 4 | target 串两套规则：CP 要求 `host:port`，池地址允许无端口 → 静默无上游 | `tunnel_policy.rs:92-96` vs `src/pingwaf.rs:1201-1213` |
| P1 | 5 | tunnel 池无会话时 route 静默改投 default 池（跨源站串流） | `src/pingwaf.rs:1401-1421` |
| P1 | 6 | `max_streams > 512` 触发 yamux `TooManyStreams`，整条会话被拆 | `server.rs:471-481` |
| P1 | 7 | 终止帧（`Revoked`/`Drain`）与 shutdown 赛跑，基本送不达 | `session.rs:179-201` + `server.rs:377` |
| P1 | 8 | 池可绑定他人 tunnel（无归属校验）+ 全量下发给每个 edge | `api/sites.rs:611-628` |
| P2 | 3 | 心跳静默超时已补，但计时器会被**出站**帧重置（残留） | `server.rs:378` |
| P2 | 9 | connector `Config` 命令绕过本地 allowlist；空 targets 无法下发 | `client/mod.rs:586-629` |
| P2 | 10 | `pair_tunnel` 非事务 + 推送无重试 | `control_plane.rs:784-836` |
| P2 | 11 | 交出 inbound 流后 `Poll::Pending`，依赖 yamux 自唤醒 | `server.rs:485-512` |
| P2 | 12 | `BridgeTask` 启动失败不回退状态，永久 502 | `registry.rs:212-223` |
| P2 | 13 | 每次 re-attach 换随机端口 + build 内 bump 导致双 reload | `registry.rs:111`、`:584-589` |
| P2 | 14 | `policy_version` 每次自增但无消费者 | `registry.rs:377-378` |
| P2 | 15 | 每个 bundle 全表扫描 + 跨租户全量下发 | `tunnel_policy.rs:78-106,167-199` |
| P2 | 16 | `ON DELETE SET NULL` 把 tunnel 池变直连池 | 迁移 `000105:195-204` |
| P3 | 17 | 旧 CP/回滚不发 `tunnels` 会关掉现存会话 | `cache/mod.rs:1919-1928` |
| P3 | 18 | `tunnel_sessions` 无外键 + delete/insert 非事务 | 迁移 `000106:22-99` |
| P3 | 19 | `TunnelRegistry::shutdown()` 死代码；`tunnel_control` 首帧无超时 | `registry.rs:616-635`、`control_plane.rs:852` |
| P3 | 20 | 访问日志热路径 `upstream_label` 线性扫描 | `registry.rs:662-678` |

---

## Findings

### [P0] 1. `detach_session` 无条件拆掉该 tunnel 的**所有** bridge，重连后新会话的桥被旧会话拆毁 `[确认]`

**证据**
- `pingwaf-tunnel/src/registry.rs:547-557`：`detach_session` 先 `retain` 掉自己（正确地保留新会话），随后却对 `key.tunnel_id == tunnel_id` 的**全部** bridge 调 `bridge.detach()`，完全不看当前登记的会话是不是被移除的那个。
- `pingwaf-tunnel/src/registry.rs:503-533`：`attach_session` 在新会话握手成功时，已经把该 tunnel 的 bridge `attach` 到**新会话**（保留原端口，这是重连无缝的关键）。
- 时序：新会话 `attach_session`（`server.rs:301`）→ 旧会话 `close(Drain)`（`registry.rs:526-530`）→ 旧 driver 退出 → `server.rs:317` `detach_session(&tunnel_id, &old)` → 新会话的 bridge 被 `stop_loop` 拆掉。

**触发条件**：任何一次连接器重连（网络抖动、edge 重启、`Drain`、CP 重推配置导致的会话替换）。

**影响**
- `bridge.detach()` 后 `Bridge::addr()` 返回 `None`，但 pingora 的 `UpstreamConf.addrs` 仍是 `127.0.0.1:<旧端口>` → 该池在最长 `RELOAD_POLL_INTERVAL = 5s`（`src/pingwaf.rs:2289`）内持续 `ECONNREFUSED`，表现为 502。
- 随后的 reload 里 `bridge_addr` 重新 `attach`，会 `bind(("127.0.0.1", 0))` 拿到**新端口**（`registry.rs:111`），于是 pingora 侧上游被重建、连接池全丢。
- `detach_session` 与 `attach_session` 各 `bump()` 一次 generation，加上 build 内 `bridge_addr` 的 `bump()`，一次重连会触发 2–3 次全量配置 reload。

**修复建议**：只有"被移除的会话就是当前会话"时才拆桥。

```rust
pub fn detach_session(&self, tunnel_id: &str, session: &Arc<Session>) {
    let bridges: Vec<Arc<Bridge>>;
    {
        let Ok(mut inner) = self.inner.write() else { return };
        let mut no_session_left = true;          // 该 tunnel 是否已无会话
        if let Some(sessions) = inner.sessions.get_mut(tunnel_id) {
            sessions.retain(|c| !Arc::ptr_eq(c, session));
            if !sessions.is_empty() {
                // 新会话接管了 bridge：端口与 accept 循环必须留着。
                no_session_left = false;
            } else {
                inner.sessions.remove(tunnel_id);
            }
        }
        if !no_session_left {
            return;
        }
        bridges = inner.bridges.iter()
            .filter(|(k, _)| k.tunnel_id == tunnel_id)
            .map(|(_, b)| Arc::clone(b))
            .collect();
    }
    for bridge in bridges { bridge.detach(); }
    self.bump();
}
```

---

### [P0] 2. `update_from_site_config` 不写 `tunnels` / `tunnel_settings`：注册首包丢策略 `[确认]`

**证据**
- `pingwaf-agent/src/cache/mod.rs:2072-2100`：`update_from_site_config` 的 `rcu` 闭包里更新了 `config_hash`、`failover_registry`、`global_fail_open`、`global_cache`、`origin_verify_cert`、`log_settings`、`sites`、`domain_index`，**唯独没有** `updated.tunnels` / `updated.tunnel_settings`（只靠 `(**current).clone()` 继承旧值）。
- 全仓 `updated.tunnels = ...` 只有一处：`pingwaf-agent/src/cache/mod.rs:1922`，位于 `update_from_bundle`。
- 该函数的调用点：`pingwaf-agent/src/client/mod.rs:386`（`register_agent` 返回的 `initial_config`）、`:969`（`ConfigReload`）、`:995`（`UpdateSite`）。
- 服务端 `sync_rules`（`pingwaf-server/src/grpc/control_plane.rs:969`）本可作为兜底，但 **agent 侧全仓没有任何 `sync_rules` 调用点**（`grep -rn "sync_rules" pingwaf-agent/ src/` 为空）。

**触发条件**：新节点/清空 `cache_dir`/首次部署的 agent 注册；或 `ConfigReload` 全量重载。

**影响**
- `CachedRules.tunnels` 为空（或停留在磁盘快照里的旧值）→ `apply_tunnel_policies`（`src/pingwaf.rs:923-948`）调 `registry.apply_policies(vec![])` → registry 空 → 连接器握手时 `registry.authenticate` 返回 `Unauthenticated`（`registry.rs:489-491`）→ 边缘回 `Rejected`，连接器按 1s→60s 退避无限重试。
- 该状态**不会自愈**：只有 CP 主动推一次 per-site `RuleUpdate`（即某个站点/全局配置被编辑）才会补上。纯新建 tunnel 后重启 edge，等于 tunnel 永久不可用。
- 同样的缺口让 `tunnel_settings`（max_streams/heartbeat）在注册首包后仍为 `None`，边缘退回默认值。

**修复建议**：在 `update_from_site_config` 里与 `update_from_bundle` 同语义地补上（注意 `tunnels` 空列表是权威、`tunnel_settings` 为 `Option` 粘性）：

```rust
// 在 update_from_site_config 的 rcu 闭包里，与 log_settings 并列
if let Some(first) = config.sites.iter().find_map(|s| s.rules.as_ref()) {
    updated.tunnels = Arc::new(
        first.tunnels.iter().map(Self::convert_tunnel_config).collect(),
    );
    if let Some(settings) = &first.tunnel_settings {
        updated.tunnel_settings = Some(TunnelSettings {
            max_streams: settings.max_streams,
            idle_timeout_secs: settings.idle_timeout_secs,
            heartbeat_secs: settings.heartbeat_secs,
        });
    }
}
```

（更彻底的做法：把两个入口合并成一个 `apply_bundle_like(bundle, sites)`，避免第三次漂移。）

---

### [P2→已修复] 3. 边缘心跳静默超时：评审期间已补上，残留"计时器会被出站帧重置"的语义问题 `[确认]`

> 这一条在我给出初稿后被实现方补上了（`server.rs:359-435` 的 `control_loop` 现在有 `tokio::time::timeout(liveness, read_frame(...))`，`server.rs:522-527` 的 `session_liveness_secs` = `max(heartbeat_secs*3, idle_timeout_secs)`）。下面的分析保留作为设计依据，只剩一个残留问题。

**残留问题**：`control_loop` 的 `select!` 每轮都会**重建** `timeout(liveness, read_frame)`（`server.rs:378`），而这个 `select!` 还有两个分支：`shutdown.changed()`（`:377`）和 `out = out_rx.recv()`（`:409`）。只要**出站**方向有帧（`PolicyUpdate`、`HeartbeatAck` 之外的任何 `send_control`），`select!` 就会进入 `out_rx` 分支并重新开始计时——**即使对端一个字节都没发**。因此一个"能收不能发"的半开连接（本端写缓冲尚可写、对端数据全部丢失）只要 CP 频繁推策略，就永远不会被回收。

**触发条件**：连接器侧网络单向中断（出方向仍能写入内核缓冲）+ CP 在 liveness 窗口内至少推一次策略。

**影响**：半开连接仍可能长期占住 bridge，`bridge_addr` 继续返回 `Some`，请求打进死隧道直到上游超时。概率比修复前低很多，但没归零。

**修复建议**：把"对端是否活着"的判据与 `select!` 的重建解耦——用一个只在**收到帧**时重置的 deadline：

```rust
let mut deadline = tokio::time::Instant::now() + liveness;
loop {
    tokio::select! {
        _ = shutdown.changed() => break,
        _ = tokio::time::sleep_until(deadline) => { warn!(...); break }
        frame = read_frame(&mut reader) => {
            deadline = tokio::time::Instant::now() + liveness;   // 只有入站帧续命
            ...
        },
        out = out_rx.recv() => { /* 不续命 */ },
    }
}
```

另外建议 accept 后 `socket.set_keepalive(Some(Duration::from_secs(30)))`（`server.rs:174-175` 现在只有 `set_nodelay`），让内核也能在完全无流量时探测死连接，而不只依赖应用层心跳。

---

### [P1] 4. target 串由两套不同规则推导：CP 要求 `host:port`，池地址校验允许无端口 → tunnel 池静默无上游 `[确认]`

> 我最初怀疑的 `https://` 前缀 / 尾随空格 / 大小写三个触发条件，逐一核对后被排除：写路径的 `normalize_origin_address`（`pingwaf-server/src/api/sites.rs:3291-3317`）已经 `trim`、剥掉 `http(s)://`、去掉尾随 `/`，并拒绝 `?`/`#`/`/`。真正可达的触发条件是**端口可选**。

**证据**
- 池节点写入：`normalize_origin_address` 用 `split_origin_host_port`（`sites.rs:3349-3364`），它明确允许 `None` 端口（`None => Some((address, None))`，且 `port.is_some_and(...)` 只在有端口时校验）——所以 `app.internal` 可以合法入库。
- CP 侧（写进 bundle 的 targets）：`pingwaf-server/src/tunnel_policy.rs:92-96` 用 `normalize_target(&peer.address)`，而 `normalize_target` 要求必须能 `rsplit_once(':')`（`protocol.rs:218-234`），无端口直接返回 `None` → 该 target **被丢弃**。
- Edge 侧（查 bridge 的 key）：`src/pingwaf.rs:1201-1213` 拿到的 `addr` 是 `app.internal`（未加端口），去和 `policy.targets` 精确比较（`registry.rs:571-573`）→ 永远不匹配 → `None` → 池被 `continue` 跳过（`src/pingwaf.rs:1221-1228`）。

**触发条件**：把一个 peer 地址写成不带端口的 `host`（API 允许），再把该池绑定到 tunnel。

**影响（双输，且完全没有面向运维的信号）**
1. bundle 的 `tunnels[].targets` 不含该地址 → 连接器 `handle_stream` 的 `self.state().allows(&target)` 为 false（`client/mod.rs:427-445`），即使边缘发来流也会被拒；
2. 边缘侧该池静默无上游，只有一条 `debug!`（`src/pingwaf.rs:1222-1226`，默认日志级别下不可见）——表现为该站点 502/503，而控制台显示配置"正常"。

**修复建议**：让"池地址"和"tunnel target"共用一条规范化路径，并在**写入时**就拒绝 tunnel 池里的无端口地址（最早失败、最容易定位）：

```rust
// sites.rs::normalize_origin_address 之后，绑定 tunnel 的池额外校验
if tunnel_id.is_some() {
    let normalized = pingwaf_tunnel::protocol::normalize_target(&address)
        .ok_or_else(|| ApiError::BadRequest(
            "a tunnel origin must be host:port (the connector dials it inside \
             the private network)".to_string()))?;
    address = normalized;
}
```

并在 `convert_cached_rules` 里也用同一个函数（而不是自己剥 scheme），保证两处对"什么是一个 target"永远一致。

---

### [P1] 5. tunnel 池无会话时，route **静默改投** default 池（跨源站串流） `[确认]`

**证据**
- `src/pingwaf.rs:1197-1228`：tunnel 池的 peer 全部 `bridge_addr == None` 时 `addrs.is_empty()` → `continue`，该池不进 `upstreams`、不进 `pool_keys`。
- `src/pingwaf.rs:1401-1421`：

```rust
let target = if pool_keys.contains(&route.pool_id) {
    route.pool_id.clone()
} else {
    match default_key.clone().or_else(|| pool_keys.first().cloned()) {
        Some(fallback) => { warn!(... "falling back to the site default pool"); fallback },
        None => { warn!(...); continue },
    }
};
```

**触发条件**：站点同时有"直连 default 池"和"指向 tunnel 池的 route"，且该 tunnel 当前无会话（连接器离线、edge 未持有会话、策略刚变更）。

**影响**：本该 502 的请求被转发到**另一个源站**。若 default 池是公网源站，等于把发往内网的请求（含 Host、Cookie、认证头、请求体）送到无关后端，并返回错误内容；对 WAF 语义而言是绕过了这条 route 的策略（路径重写、IP 组限制、upstream_host 都按 route 生效，但源站被换掉）。日志只有一条 `warn`。

**修复建议**：区分"池本身没配 peer"与"池因 tunnel 无会话而缺席"。给 `convert_cached_rules` 记一个 `tunnel_pools_missing: HashSet<String>`，route 命中它时**不要**回退：

```rust
if tunnel_pools_missing.contains(&route.pool_id) {
    // tunnel 暂时不可用：这条 route 直接不生成 location（503/404），
    // 绝不改投其它源站。
    warn!(site=%site.domain, route=%route.id, tunnel=%..., "tunnel unavailable, route skipped");
    continue;
}
```

---

### [P1] 6. `max_streams_per_session > 512` 时，yamux `TooManyStreams` 会拆掉**整条会话** `[确认]`

**证据**
- `pingwaf-tunnel/src/server.rs:471-481`（`drive_connection` 内）：`poll_new_outbound` 的 `Poll::Ready(Err(..))` 分支只把当前 waiter 置为 `ProtocolError`，然后 `return Poll::Ready(())`（`:480`）—— 直接结束 `drive_connection`，drop 整条 yamux 连接。
- `yamux 0.14.1` 的 `Config::default().max_num_streams = 512`（`~/.cargo/registry/.../yamux-0.14.1/src/lib.rs:90`），超出即 `ConnectionError::TooManyStreams`（`connection.rs:493-497`）。
- 边缘侧的并发上限来自 `settings.max_streams`（`session.rs:121-126`），其 clamp 范围是 `1..=4096`（`pingwaf-server/src/models/tunnels.rs:96-97`），而两侧都用 `yamux::Config::default()`（`server.rs:181-185`、`client/mod.rs:263-267`），**从未**把 settings 喂给 yamux。

**触发条件**：运维把 `max_streams_per_session` 调到 >512（控制台允许到 4096），且同时并发流数达到 512。

**影响**：`Session::open_stream` 认为还没到上限（例如 1024），于是继续放行；yamux 到 512 时返回 `TooManyStreams` → driver 退出 → **所有在途代理连接被 reset**，连接器侧整条会话重建。属于"配置合法的值触发会话级故障"。

**修复建议**：两处都改。

```rust
// 1) 让 yamux 的上限与策略一致（两侧都设）
let mut cfg = yamux::Config::default();
cfg.set_max_num_streams(settings.max_streams.clamp(1, 4096) as usize);
let connection = yamux::Connection::new(stream.compat(), cfg, yamux::Mode::Server);

// 2) 单流错误不要杀会话：把 pending 放回队列并继续驱动
Poll::Ready(Err(error)) => {
    if let Some(waiter) = pending.take() {
        let _ = waiter.send(Err(ErrorCode::StreamLimit));
    }
    warn!(... "cannot open a tunnel stream: {error}");
    // 不 return：让 poll_next_inbound 继续驱动；若确属 Closed 再退出
}
```

---

### [P1] 7. 终止控制帧（`Revoked` / `Drain`）几乎不可能送达；`Drain` 的 grace 语义完全没实现 `[确认]`

**证据**
- `pingwaf-tunnel/src/session.rs:179-201`：`close()` 先 `control_tx.try_send(frame)`，**紧接着** `shutdown_tx.send(true)`，然后才 spawn 一个"200ms 后 abort 控制任务"的兜底。
- `pingwaf-tunnel/src/server.rs:377` 与 `:409`：`control_loop` 的 `select!` 同时有两个就绪分支（`shutdown.changed()` 与 `out_rx.recv()`）时，`tokio::select!` **默认随机**选一个——约一半概率走 `break`，帧根本不写。
- `pingwaf-tunnel/src/server.rs:453-455`：`drive_connection` 的 `select!` 一旦看到 shutdown 立即返回，`connection` 被 drop → yamux 连接关闭 → 所有流 reset。因此即使 `control_loop` 选中写分支，写操作也在和"连接被拆"赛跑。
- 200ms 窗口因此没有意义：连接早已在 `shutdown_tx.send(true)` 的那一刻被判死刑。

**触发条件**：任何 `Session::close`——tunnel 被禁用/删除/凭据轮换（`registry.rs:391-427`）、会话替换（`registry.rs:526-530`）、`registry.shutdown()`。

**影响**：连接器只看到 EOF/RST，无法区分"被撤销"与"网络断开"，日志与运维判断失真；`ControlFrame::Drain { grace_secs }` 在 `protocol.rs:133-135` 声明的"停止接新活、把手上的活做完再退出"从未实现（边缘永远发 `grace_secs: 0` 并且立刻拆流）。

**修复建议**：把"写终止帧"变成关闭流程的**前置条件**，由控制任务负责触发 shutdown。

```rust
// session.rs
pub fn close(&self, frame: ControlFrame) {
    if self.closed.swap(true, Ordering::SeqCst) { return; }
    // 只入队；由 control_loop 写完终止帧后再发 shutdown。
    if self.control_tx.try_send(frame).is_err() {
        let _ = self.shutdown_tx.send(true);       // 队列满才立即兜底
    }
}

// server.rs control_loop：终止帧写完后主动收尾
if terminal {
    let _ = write_frame(&mut writer, &frame).await;
    let _ = writer.shutdown().await;
    let _ = shutdown_tx.send(true);               // 此时才拆连接
    return;
}
```

并给"等控制任务收尾"设一个短超时（例如 1s）后强制 `shutdown_tx.send(true)`，避免写阻塞把关闭流程卡死。

---

### [P1] 8. `resolve_pool_tunnel` 没有归属校验：任意站点可绑定他人 tunnel（跨租户） `[确认]`

**证据**
- `pingwaf-server/src/api/sites.rs:611-628`：只做 `find_by_id(tunnel_id).is_some()`，没有 `created_by`/可见性校验；`create_pool`（`:2671-2672`）与 `update_pool`（`:2808-2809`）都用它。
- `pingwaf-server/src/api/tunnels.rs:157-167`（`list` 的可见性）：非管理员能看到"自己的站点绑定过的 tunnel"——而绑定动作本身没有校验，构成循环。
- `pingwaf-server/src/tunnel_policy.rs:167-199`（`bundle_tunnels`）：**所有** tunnel（含名称、`credential_sha256`、内网 target 列表）都会写进**每个站点**的 bundle（`grpc/config.rs:1826-1830`），所以每个 edge 都持有全部租户的 tunnel 策略。
- `pingwaf-server/src/tunnel_policy.rs:78-106`：target 列表来自**所有**池的 peer 地址，不按租户过滤。

**触发条件**：非管理员获知他人 tunnel 的 UUID（配置导出、工单、截图、日志都可能），把自己的池 `tunnel_id` 指向它。

**影响**：自己的站点可以代理到他人内网 origin（target 集合由他人池节点决定），并且该 tunnel 随后会出现在自己的 `GET /api/v1/tunnels` 列表里（含 `connector_hostname`、`targets`、会话与 edge 名称）。这是跨租户的授权缺口，不只是信息泄露。（管理端写操作有 `require_write` 兜底，所以"改/删他人 tunnel"不成立，但"借用他人 tunnel 出网"成立。）

**修复建议**

```rust
async fn resolve_pool_tunnel(
    state: &AppState, current: &AuthUser, raw: Option<&str>,
) -> Result<Option<Uuid>, ApiError> {
    ...
    let row = tunnel_connector::Entity::find_by_id(tunnel_id)
        .one(&state.db).await?
        .ok_or_else(|| ApiError::BadRequest(format!("tunnel {tunnel_id} does not exist")))?;
    if !current.is_admin() && row.created_by != Some(current.id) {
        // 与 ensure_visible 一致：不泄露存在性
        return Err(ApiError::NotFound("tunnel not found".to_string()));
    }
    Ok(Some(tunnel_id))
}
```

同时让 `bundle_tunnels` 接受 `visible_tunnel_ids`（按 agent 可见站点裁剪），避免把全部租户的 tunnel 与内网地址推给每个 edge。

---

### [P2] 9. 连接器 `apply_command(Config)` 绕过本地 allowlist（第二道防线失效） `[确认]`

**证据**
- 本地白名单的语义在 `pingwaf-tunnel/src/client/mod.rs:407-416`（`exchange_hello`）与 `:679-688`（`PolicyUpdate`）里都做了 `config.allowed_targets.is_empty() || allowed_targets.contains(target)` 过滤。
- `pingwaf-tunnel/src/client/mod.rs:586-629` 的 `Config` 分支直接 `guard.targets = config.targets;`（`:608`），**没有**同一过滤。
- `Config` 命令是 CP 在每次 ingress/设置变更时主动推的（`pingwaf-server/src/grpc/mod.rs:411-455` 的 `notify_tunnel_connectors`）。

**触发条件**：CP 下发的 `TunnelConnectorConfig.targets` 里包含不在 connector 本地 `allowed_targets` 中的地址（CP 侧 targets 来自池 peer，本身不受 connector 本地配置约束）。

**影响**：`ConnectorConfig.allowed_targets` 文档（`client/mod.rs:87-89`）声明的"local second line of defence"在 Config 路径上不生效；一个被入侵/配错的 CP 可以让内网 connector 拨任意（池里登记过的）地址。

**修复建议**：抽一个函数，三条路径共用。

```rust
fn filter_targets(&self, targets: Vec<String>) -> Vec<String> {
    targets.into_iter().filter(|t| {
        normalize_target(t).is_some()
            && (self.config.allowed_targets.is_empty()
                || self.config.allowed_targets.iter().any(|e| e == t))
    }).collect()
}
// apply_command: guard.targets = self.filter_targets(config.targets);
```

顺带修掉 `:607-609` 的 `if !config.targets.is_empty()`：空列表被当成"无变化"，CP 因此**无法**把某个 tunnel 的 targets 清空（只能靠禁用 tunnel）。

---

### [P2] 10. `pair_tunnel` 非事务：凭据已落库、pairing token 已消费后失败即"砖化" `[确认]`

**证据**：`pingwaf-server/src/grpc/control_plane.rs:784-836`（`pair_tunnel`）

```rust
active.credential_sha256 = Set(Some(digest_hex(&credential)));
active.pairing_token_hash = Set(None);          // token 一次性，此处已消费
active.pairing_token_expires_at = Set(None);
active.update(&self.db).await.map_err(db_status)?;   // ← :799 已提交

crate::grpc::push_config_to_all(&self.db, &self.agents).await;   // :820 忽略返回值

let ingress = crate::tunnel_policy::ingress_endpoints(&self.db).await.map_err(db_status)?; // :822-824 失败则 RPC 报错
let targets = crate::tunnel_policy::targets_for_tunnel(&self.db, tunnel_id).await.map_err(db_status)?; // :825-827
```

**触发条件**：`active.update` 之后任一 DB 查询失败（连接抖动、超时），或 `push_config_to_all` 部分失败/超时。

**影响**：
- 凭据已轮换、token 已清空，但连接器收到的是 gRPC 错误 → 它没有新凭据，只能重新配对；旧 token 已失效，运维必须重新签发。tunnel 在人工介入前不可用。
- `push_config_to_all` 的返回值（delivered 数）被丢弃：若这次推送没到 edge，edge 手里仍是旧 digest（或空），连接器即使拿到凭据也会被 `Unauthenticated` 拒绝，而**没有重试**。

**修复建议**：把"校验 token + 写凭据 + 清 token"放进一个 `Transaction`；`push_config_to_all` 移到 `Response` 构造之后（或 `tokio::spawn`），并对其结果做一次带退避的重试/记录告警：

```rust
let txn = self.db.begin().await.map_err(db_status)?;
// ... token 校验（带 FOR UPDATE）+ 凭据写入 ...
txn.commit().await.map_err(db_status)?;

let (ingress, targets) = /* 先在事务外算好，失败则整体不轮换 */;

tokio::spawn({
    let db = self.db.clone(); let agents = self.agents.clone();
    async move {
        for attempt in 0..3 {
            if crate::grpc::push_config_to_all(&db, &agents).await > 0 { break }
            tokio::time::sleep(Duration::from_secs(1 << attempt)).await;
        }
    }
});
```

---

### [P2] 11. `drive_connection` 在交出 inbound 流后返回 `Pending`，驱动能否继续依赖 yamux 内部自唤醒 `[确认（机制）/推断（脆弱性）]`

**证据**
- `pingwaf-tunnel/src/server.rs:485-512`：`poll_next_inbound` 返回 `Ready(Some(Ok(stream)))` 时，闭包把流交出去（`:490`），然后**无条件** `Poll::Pending`（`:512`）。
- yamux 的 `Active::poll` 在产出新流的那一次调用里是 `return Poll::Ready(...)`（`~/.cargo/.../yamux-0.14.1/src/connection.rs:469-472`），**不会**注册 socket waker；返回 `Pending` 前最后一次 poll 是 `Ready`，所以这一次闭包返回 `Pending` 时没有 socket waker。
- 目前能继续工作，是因为 `stream_receivers` 为空时 yamux 记下了 `no_streams_waker`（`connection.rs:455`），而 `make_new_inbound_stream` 会 `take()` 并 `wake()` 它（`connection.rs:819-822`）——正是本任务的 waker，于是任务被自重排一次；第二次轮询 `poll_next_inbound` 走到 `Pending` 分支才注册 socket waker，并把已在 codec 缓冲里的 hello DATA 派发进流缓冲。`server::tests::a_session_is_accepted_with_the_right_credential` 0.01s 通过，印证了这条自唤醒链。

**触发条件**：只有在"本次轮询产出了 inbound 流"的那一次才会缺 socket waker。边缘只接受一条 inbound 流（控制流），所以恰好只发生一次、且正好在需要它的时刻。一旦出现第二条 inbound 流（协议违规、被 `drop`，`server.rs:491-499`）或 yamux 内部行为变化，驱动可能在无人唤醒的情况下停摆，表现为控制流读不到心跳、也读不到对端关闭。

**修复建议**：不要依赖自唤醒。交出流后继续把 `poll_next_inbound` 推到 `Pending` 再返回：

```rust
// 在 Ready(Some(Ok(stream))) 分支末尾
first_control.take() ... ;
// 重新走一次，确保注册 socket waker
if let Poll::Ready(..) = connection.poll_next_inbound(cx) { /* 处理或忽略 */ }
```

或把闭包改成 `loop { ... }`，只在三个 poll 全部 `Pending` 时返回 `Poll::Pending`。

---

### [P2] 12. `Bridge` 状态机没有失败回退：`from_std` 失败后 `attached` 仍为 true，永久 502 `[确认]`

**证据**
- `pingwaf-tunnel/src/registry.rs:136-169`：`attach` 先 `handle.spawn(BridgeTask{..}.run())`，**随后**才 `state.attached = true; state.port = port; state.session = Some(session);`
- `pingwaf-tunnel/src/registry.rs:212-223`：`BridgeTask::run` 里 `TcpListener::from_std(self.listener)` 失败只 `warn!` 然后 `return`，没有任何回写 Bridge 状态的路径。
- `pingwaf-tunnel/src/registry.rs:101-108`：`attach` 的幂等判断是 `state.attached && ptr_eq(session)` —— 于是同一会话**永远不会**重试。

**触发条件**：`from_std` 失败（fd 无法注册到 reactor，例如 io_uring 环境下的 EPERM、fd 已被关闭等，概率低但存在）。

**影响**：`addr()` 返回一个没人监听的端口，`is_attached()` 为 true，`upstream_label` 也照常映射；pingora 每次连接都 `ECONNREFUSED` → 该上游永久 502，直到会话变化或策略变化触发重建。

**修复建议**：让 `BridgeTask` 在启动失败时把状态复位；最简单的做法是把 `Arc<Bridge>` 传进任务：

```rust
let bridge = Arc::new(Bridge::default());
// attach 里：task 持有 Arc<Bridge>，失败时 self.bridge.mark_unbound();
fn mark_unbound(&self) {
    if let Ok(mut state) = self.state.lock() {
        state.attached = false;
        state.session = None;
    }
}
```

（`attach` 里也应在 `spawn` 前就把 `state` 填好，让"任务已启动"与"状态已发布"的先后关系不产生窗口。）

---

### [P2] 13. 每次重新 attach 都换一个随机端口：上游地址抖动 + 额外的全量 reload `[确认]`

**证据**
- `pingwaf-tunnel/src/registry.rs:111`：`std::net::TcpListener::bind(("127.0.0.1", 0))` —— 端口由内核分配，`stop_loop` 之后再 `attach` 必然换端口。
- `pingwaf-tunnel/src/registry.rs:584-589`：`bridge_addr` 里 `before != after` 就 `bump()`，而 `bump` 发生在 `build_reload_config` **内部**（`src/pingwaf.rs:2259-2261`），此时 `tracker` 已经算好了 key（`:2245`），所以 `tracker.succeeded(hash)` 存的是**旧** key → 下一次轮询必然再 reload 一次。

**影响**：一次会话变化 = 2–3 次 `apply_reload`（每次重建 upstream/location/certificate provider）；每次 bridge 重建 pingora 侧上游地址变化，连接池与健康状态清零。功能正确，但放大抖动，且与 finding 1 叠加后重连代价很高。

**修复建议**：`stop_loop` 时保留端口（不 `abort` 而是 `notify_waiters` + 等待任务结束再重绑同一端口），或在 reload 之后重新读取 `reload_key` 再 `succeeded`（把 build 期间的 bump 吸收掉）：

```rust
let converted = build_reload_config(&watcher_cache);
let errors = apply_reload(...).await;
if errors.is_empty() {
    tracker.succeeded(reload_key(&watcher_cache));   // ← 用 build 之后的值
}
```

---

### [P2] 14. `policy_version` 每次 `apply_policies` 自增，但没有任何消费者 `[确认]`

**证据**
- `pingwaf-tunnel/src/registry.rs:377-378`：`next_version = self.policy_version.fetch_add(1, ..) + 1` 在**任何**调用（即使策略完全相同）都自增。
- 消费点只有：`server.rs:268`（`HelloOk.policy_version`）、`server.rs:392`（`HeartbeatAck.policy_version`）；连接器侧 `client/mod.rs:358` `let _ = policy_version;` 丢弃，`:690` `Ok(ControlFrame::HeartbeatAck { .. }) => {}` 也丢弃。
- `protocol.rs:109-111` 注释声称"a mismatch on heartbeat triggers a PolicyUpdate"，边缘并没有做这个比较。

**影响**：`HeartbeatAck.policy_version` 每 5s 轮询就可能变一次，对端完全忽略；协议里这套版本协商是死代码，未来若真按它做增量同步会立刻误判（版本永远在变）。

**修复建议**：只在策略内容真正变化时自增（把 `fetch_add` 移到 `changed == true` 分支），或者在边缘 `control_loop` 里真正实现"版本不一致就推 PolicyUpdate"，让协议自洽。

---

### [P2] 15. `bundle_tunnels` 每次构建 bundle 都全表扫描 + 把全部租户的 tunnel 推给每个 edge `[确认]`

**证据**
- `pingwaf-server/src/tunnel_policy.rs:78-106`：`targets_by_tunnel` 无条件 `site_upstream_pools::find().all()` + `site_upstreams::find().all()`。
- `pingwaf-server/src/tunnel_policy.rs:167-199`：`bundle_tunnels` 再 `load_settings`（可能 INSERT）+ `tunnel_connectors::find().all()`。
- 调用点在 `build_rule_bundle`（`pingwaf-server/src/grpc/config.rs:1826-1830`），即**每个站点 × 每个 agent** 一次。

**影响**：`N_sites × M_agents` 次全表扫描（peer 表通常最大），`push_config_to_all` 在 pairing 的请求路径上同步执行，pairing 延迟随部署规模线性增长。同时是 finding 8 的信息暴露面。

**修复建议**：一次 push 内只算一次（把 `targets_by_tunnel` 提到 `push_config_to_all`/`build_site_config` 外层，按 `bundle_cache` 的粒度复用）；或按 `tunnel_settings.updated_at` + 池表 `max(updated_at)` 做短期缓存；并按 agent 可见 tunnel 裁剪。

---

### [P2] 16. `ON DELETE SET NULL` 把 tunnel 池悄悄变成"直连池" `[确认]`

**证据**
- `pingwaf-server/src/migration/m20240101_000105_tunnel_connectors.rs:195-204`：`fk_site_upstream_pools_tunnel ... on_delete(SetNull)`。
- `pingwaf-server/src/api/tunnels.rs:317-320` 的文档注释确认："the foreign key clears their `tunnel_id`, which turns them back into direct origins"。
- 直连时 `src/pingwaf.rs:1206-1207` 走 `addr.to_string()`，即**边缘自己去拨 `10.0.0.5:80`**。

**触发条件**：删除一个仍被池引用的 tunnel。

**影响**：原本只在内网可达的地址变成边缘直连目标：不可路由时是静默 502（且没有任何"配置已被改变"的告警）；若地址在边缘侧可路由（同 VPC、公网 DNS 名），则流量行为突然改变并绕过了 tunnel 的内网隔离初衷。删除动作本身没有二次确认/引用检查。

**修复建议**：`RESTRICT` + 删除前在 API 里显式解绑并提示"这些池将变成直连，请确认"；或删除时把相关池置为 `disabled` 语义（`UpstreamConf` 不生成），而不是静默改成直连。

---

### [P3] 17. 旧 CP（或 CP 回滚）不发 `tunnels` 时，`apply_policies(vec![])` 会关掉现存会话 `[确认]`

**证据**
- `pingwaf-agent/src/cache/mod.rs:1919-1928`：空列表被视为权威（"an empty list is authoritative and removes a tunnel that was deleted"）。
- `pingwaf-proto/proto/control_plane.proto:466-470`：注释写的是 "Empty = no tunnels (an old server never sends them)" —— 两者语义冲突。
- `registry.rs:417-429`：任何"策略里不存在"的 tunnel，其会话都会被 `Revoked`。

**影响**：新 CP 推过 tunnels → 回滚到旧 CP → 下一次 bundle 把 tunnels 清空 → 所有会话被撤销、bridge 拆掉。旧 CP 不会重新下发 tunnels，直到再次升级。`tunnel_settings` 用 `Option` 做了粘性处理，`tunnels` 没有，不对称。

**修复建议**：与 `tunnel_settings` 对齐成 `Option<Vec<TunnelConfig>>`（proto 已经是 `repeated`，可用 `optional` 包装或加 `has_tunnels` 版本位），旧 CP 不发时保持上次值。

---

### [P3] 18. `tunnel_sessions` 无外键 + 心跳 delete/insert 非事务 `[确认]`

**证据**
- `pingwaf-server/src/migration/m20240101_000106_tunnel_sessions.rs:22-99`：`tunnel_id` / `agent_id` 都是裸 uuid，没有 `FOREIGN KEY`。
- `pingwaf-server/src/grpc/control_plane.rs:3684-3714`：先 `delete_many(agent_id)`，再逐条 `insert`，不在事务里；插入失败只 `warn!`。

**影响**：agent 被删除后其 `tunnel_sessions` 行永久残留（tunnel 页面会显示一个已不存在的 edge）；同一 agent 的重连窗口内两条心跳流并发时，`delete`+`insert` 交错会撞 `idx_tunnel_sessions_tunnel_agent` 唯一索引，被 `warn` 吞掉，这一轮会话上报丢失（下一轮自愈）。

**修复建议**：加 `FOREIGN KEY (agent_id) REFERENCES agents(id) ON DELETE CASCADE`、`(tunnel_id) REFERENCES tunnel_connectors(id) ON DELETE CASCADE`；把 delete+insert 放进一个事务；插入用 `ON CONFLICT (tunnel_id, agent_id) DO UPDATE`。

---

### [P3] 19. `TunnelRegistry::shutdown()` 是死代码；`tunnel_control` 首帧无超时 `[确认]`

- `pingwaf-tunnel/src/registry.rs:616-635` 的 `shutdown()` 全仓无调用者（`grep -rn "registry.shutdown" --include=*.rs` 为空），进程优雅退出时不会给连接器发 `Drain`，也不拆 bridge。建议要么在 `run_agent` 的 shutdown 路径调用，要么删掉以免误导。
- `pingwaf-server/src/grpc/control_plane.rs:852`：`inbound.next().await` 没有超时，客户端可以建立流后不发 hello，长期占用一个 task 与一条 HTTP/2 流（该 RPC 未接入 `consume_agent_registration` 限流）。建议 `tokio::time::timeout(Duration::from_secs(10), inbound.next())`。

### [P3] 20. 访问日志热路径的 `upstream_label` 是线性扫描 + 每请求取锁 `[确认]`

`pingwaf-agent/src/lib.rs:351-355` 的 `tunnel_upstream_label` 在每条访问日志上调用；`registry.rs:662-678` 的 `upstream_label` 先判 loopback，然后持 registry 读锁遍历**所有** bridge 并逐个取 bridge mutex。直连源站不受影响（loopback 早退），但本地回环后端（`127.0.0.1:port` 的普通上游）也会走全量扫描。建议加一个 `port -> label` 的 `RwLock<HashMap<u16, String>>` 反向索引，在 `attach`/`detach` 时维护。

---

### [P1] 21. 当前树测试失败：`authenticate` 对 disabled tunnel 改回 `Unauthenticated`，与测试和 `server.rs` 的分支不一致 `[确认]`

**证据**
- `pingwaf-tunnel/src/registry.rs:498-502`：`if !policy.enabled { return Err(ErrorCode::Unauthenticated); }`（注释说明是为了不向未认证对端泄露"该 tunnel 存在但被禁用"）。
- `pingwaf-tunnel/src/registry.rs:753-756`：测试仍断言 `Some(ErrorCode::TunnelDisabled)`。
- `pingwaf-tunnel/src/server.rs:274-279`：`ErrorCode::TunnelDisabled => "this tunnel is disabled"` 这条分支现在**不可达**。

**触发条件**：`cargo test -p pingwaf-tunnel --lib`（10:20 复跑即失败）。

**影响**：CI 红；且运维排查时连接器日志只会说"the tunnel credential was not accepted"（`server.rs:278`），无法区分"密码错"和"管理员把 tunnel 禁用了"——这两个动作的处置完全不同。信息隐藏的收益（不泄露 tunnel 是否存在）在这里其实不成立：`TunnelDisabled` 只在**凭据正确**时才返回，攻击者拿不到凭据就走不到那条分支。

**修复建议**：二选一，但必须自洽——
- 若保留信息隐藏：删掉 `server.rs:275-277` 的死分支，并把测试改成断言 `Unauthenticated`，同时在 `protocol.rs` 的 `ErrorCode::TunnelDisabled` 上注明"仅用于已认证后的运行时撤销"。
- 若保留可诊断性（推荐）：`authenticate` 里 disabled 仍返回 `TunnelDisabled`（`TunnelPolicy::accepts` 里已经要求 `enabled`，所以凭据错误仍走 `Unauthenticated`，不会泄露存在性）。

---

## 确认正确的关键点

1. **`Compat` 方向正确**：TLS 流 `tokio → futures`（`server.rs:182` `stream.compat()`、`client/mod.rs:264` `tls.compat()`），yamux `Stream` `futures → tokio`（`server.rs:209`、`registry.rs:279`、`client/mod.rs:271`）。没有反向误用。
2. **首条控制流 oneshot 交接安全**：`first_control` 只被 `take()` 一次；握手超时后 `first_rx` 被 drop，`control.send(stream)` 失败并丢弃该流（`server.rs:467-482`），不会把数据流误当控制流。
3. **握手早退不泄漏 driver**：`handshake` 的每个提前返回都会 drop `open_tx`（`server.rs:191`），`drive_connection` 的 `open_rx.poll_recv` 随即得到 `Ready(None)` 并结束（`server.rs:437-444`），yamux 连接与 socket 一并释放。这一点我最初怀疑是泄漏，逐条验证后确认是正确设计。
4. **pending oneshot 在连接关闭时被正确清理**：`pending` 与 `open_rx` 一起 drop → receiver 得到 `RecvError` → `open_stream` 的 `_ => Err(ProtocolError)` 兜底（`session.rs:134-138`），不会永久挂起。
5. **`poll_new_outbound` 与 `poll_next_inbound` 共用一个 `poll_fn`**：连接所有权唯一（`drive_connection` 是唯一 owner），无借用冲突；`poll_new_outbound` 只在有 pending 请求时调用，不存在"没有活却每轮空转"的饥饿。
6. **凭据模型**：只存 SHA-256 digest（`models/tunnels.rs:42-44`）、常量时间比较（`protocol.rs:184-193`）、空/畸形 digest 一律不匹配（`protocol.rs:170-181`），边缘与 CP 两侧都校验。评审期间还补上了"未知 tunnel 也走一次 digest 比较"的时序侧信道防护（`registry.rs:489-497`）。
7. **目标校验严格**：拒绝 scheme、path、userinfo、空白、控制字符、端口 0、无方括号的裸 IPv6、非法 DNS label（`protocol.rs:202-255`），并有正反两组单测。
8. **帧边界安全**：4 字节长度 + `MAX_CONTROL_FRAME` 上限 + 超限时"一个字节都不写"（`protocol.rs:257-298`、`471-481`），不会给对端留下截断帧。
9. **无会话即无上游**：`Bridge` 只在有会话时持有监听器，`bridge_addr` 在无会话/禁用/target 不在策略内时返回 `None`（`registry.rs:551-577`），健康探针语义成立（finding 3 的半开场景除外）。
10. **`sites.json` 向后兼容**：`CACHE_FORMAT_VERSION` 保持 1，新字段全部 `#[serde(default)]`（`cache/mod.rs:125-133`、`:1296-1300`、`:1318-1330`），旧快照可加载；旧 agent 收到含 `tunnels` 的 bundle 时 proto3 未知字段被忽略、旧代码不读，无破坏。
11. **迁移可逆**：`000105`/`000106` 的 `down()` 顺序正确（先 drop FK/索引再 drop 列/表），目标库只有 Postgres（`Cargo.toml:559`），`now()`/`ON CONFLICT`/`drop_foreign_key` 均合法。
12. **`tunnel_settings` 进了配置版本目录**：`config_catalog.rs:238-245` 的 `GLOBAL_TABLES`（含单测断言计数），配置版本页能看到变化。
13. **证书链**：自签 leaf + SHA-256 pin + 过期检查（`verify.rs:65-96`），空 pin 列表直接报错而非"信任一切"（`verify.rs:55-57`）；私钥 0600 + 原子写（`cert.rs:205-234`，有单测）。
14. **`open_stream` 配额与 lease**：`fetch_add` 后超限回滚，`StreamLease::drop` 兜底递减（`session.rs:44-52`、`115-139`），失败路径（超时/发送失败/错误码）都会让 lease 掉出作用域，无泄漏。

---

## 建议补的测试

**已有覆盖**（不重复列）：`pingwaf-tunnel` 29 个 lib 单测（协议编解码、目标校验、凭据比较、证书生成/pin、限流器、握手成功/拒绝、bridge 绑定、配额与 lease）；`e2e/specs/tunnel.spec.ts` 两个 Playwright 用例，但**只覆盖控制台 UI**（创建/改名/禁用/重配对/撤销/删除、池绑定持久化），不触及任何运行期路径。

下面按"能复现哪个 finding"排序，前 4 条是必补：

1. **重连不拆新桥**（finding 1）：`registry` 单测——`attach_session(s1)` → `bridge_addr` 拿到 port → `attach_session(s2)`（s1 被 `close`）→ `detach_session(t, &s1)` → 断言 `bridge_addr` **仍返回同一个 port**，且 `upstream_label` 仍可反查。现有测试只覆盖"detach 之后变 None"（`registry.rs:724-746`），恰好把 bug 行为固化成了期望。
2. **注册首包带 tunnels**（finding 2）：构造一个 `proto::SiteConfig`，其中每个 `SiteConfig.sites[i].rules.tunnels` 非空，调 `update_from_site_config`，断言 `cache.all_sites().tunnels.len() == N` 且 `tunnel_settings.is_some()`。
3. **边缘心跳静默超时**（finding 3）：`TunnelSettings { heartbeat_secs: 5 }` 的会话，握手后不再发任何帧，断言在 ~15s 内会话被注销、`bridge_addr` 变 `None`（测试里可把超时乘数注入为 `#[cfg(test)]` 的 50ms）。
4. **控制帧能持续被读到**（finding 11 + 心跳）：握手成功后，客户端再发一个 `Heartbeat`，断言服务端在 1s 内 `record_rtt` 被更新（当前没有任何测试覆盖"第二条控制帧"，这正是 finding 11 的盲区）。
5. **流上限行为**（finding 6）：`max_streams = 600`（> yamux 512），并发打开 520 条流，断言会话**没有**被拆（`session_count()` 仍为 1），且被拒的请求得到 `ErrorCode::StreamLimit`。
6. **终止帧送达**（finding 7）：`apply_policies` 把 tunnel 置为 disabled 后，在客户端侧断言收到 `Revoked`（而不是 EOF）。当前测试完全覆盖不到，因为帧本来就丢了。
7. **目标串一致性**（finding 4）：池节点写成无端口的 `app.internal` 时，断言 `targets_by_tunnel` 与 `convert_cached_rules` 对"这是不是一个合法 target"给出**同一个**答案（现在是"两侧都拒绝，但一边是丢弃、一边是静默无上游"）；绑定 tunnel 的池写入无端口地址应直接 400。
8. **路由不回退**（finding 5）：tunnel 池无会话 + 站点有 default 直连池时，断言该 route 的 location **不存在**（而不是 `upstream = default`）。
9. **旧快照含/不含 tunnels**：`sites.json` 无 `tunnels` 键时加载为 `[]`；含 `tunnels` 但条目缺 `enabled` 时为 `false`（补 `oidc_absent_in_old_snapshot_defaults_to_none` 同款测试）。
10. **`apply_policies` 空列表**：有会话时 `apply_policies(vec![])` 断言会话被 `Revoked` 且 `changed == true`（当前行为如此，但缺测试；finding 17 的兼容性改造需要它作为回归基线）。
11. **`pair_tunnel` 失败路径**：mock 一个在 `active.update` 之后失败的 DB，断言 RPC 返回错误时凭据**没有**被轮换（事务化之后）。
12. **并发心跳不撞唯一索引**：两个 `persist_tunnel_state` 并发执行，断言不产生 `warn` 级错误且最终只有一行。
13. **`bridge_addr` 的 attach 幂等**：连续调 10 次，断言端口不变、`generation` 只 `bump` 一次（防 finding 13 的 reload 放大）。

---

## 评审期间已被修复（不需要再改，仅记录以免重复处理）

评审窗口里实现方并行改了几处，其中 4 处正好落在我初稿的 finding 上，已确认生效：

| 事项 | 现在的证据 | 原 finding |
|---|---|---|
| 边缘对控制流做静默超时，半开连接会被回收 | `server.rs:359-435`（`timeout(liveness, read_frame)`）、`server.rs:522-527`（`session_liveness_secs = max(heartbeat*3, idle_timeout)`） | finding 3 主体 |
| 凭据轮换/撤销时立即关闭现存会话（不再等对端发现） | `registry.rs:391-427`（`credential_changed` → `close(Revoked)`），并有单测 `rotating_the_credential_closes_the_live_session` | 初稿已移除 |
| 未知 tunnel 也做一次 digest 比较（时序侧信道） | `registry.rs:489-497` | 新增的好实践 |
| pairing 成功后主动撤销旧控制流，避免控制台显示"在线"而数据面已被拒 | `control_plane.rs:809-819` | 与 finding 10 相关但**未解决**事务性问题 |

注意：上表第 4 项没有解决 finding 10 —— `push_config_to_all` 仍然无重试、`ingress_endpoints`/`targets_for_tunnel` 仍然在凭据已提交之后才执行。

---

## 附：本次运行的命令

```
# 10:10 —— 评审开始时
$ cargo check -p pingwaf-tunnel --lib
warning: Cargo.toml: file `src/main.rs` found to be present in multiple build targets
    Checking pingwaf-tunnel v0.32.50
    Finished `dev` profile [unoptimized + debuginfo] target(s) in 0.60s

$ cargo test -p pingwaf-tunnel --lib
test result: ok. 29 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.02s

# 10:20 —— 实现方改动 registry.rs 之后复跑
$ cargo test -p pingwaf-tunnel --lib
failures:
---- registry::tests::authentication_requires_the_right_credential_and_an_enabled_tunnel stdout ----
thread '...' panicked at pingwaf-tunnel/src/registry.rs:755:9:
assertion `left == right` failed
  left: Some(Unauthenticated)
 right: Some(TunnelDisabled)
test result: FAILED. 28 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out
```