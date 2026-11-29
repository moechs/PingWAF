# Tunnel 功能 SRE / 平台运维评审

- 评审对象：`/Users/shuaizeng/Documents/work/newapi/pingwaf`（工作树，未提交）
- 评审视角：大规模边缘网关运维、Kubernetes/systemd 部署、发布流水线、可观测性、故障演练
- 评审方式：**只读**阅读 + 轻量验证（`bash -n install.sh`、`install.sh --dry-run`、两次 `cargo check -p pingwaf-tunnel`）
- 快照说明：评审期间工作树被并发修改（`pingwaf-tunnel/src/main.rs`、`Cargo.toml` 于 10:12 新增了 `--status-file` 机制）。下文行号以 **2026-11-25 10:1x 的快照** 为准；若代码继续变动，请以引用的**符号名**定位，不要只信行号。
- 已验证命令（结果见文末「复现命令」）：
  - `bash -n install.sh` → 通过
  - `./install.sh --mode tunnel --server-url https://10.0.0.5:9090 --token t --dry-run` → 通过，打印计划
  - `cargo check -p pingwaf-tunnel --no-default-features --tests` → **失败（E0432，exit 101）**
  - `cargo check -p pingwaf-tunnel --bins` → 通过（1.09s，说明 connector 本体可编译）

---

## 总体结论

**需修复后上线。**

数据面设计（TLS + yamux + 每 `(tunnel, target)` 一条 127.0.0.1 桥接监听器、凭证只以 SHA-256 下发、指纹固定、bridge 无 session 即无上游）是站得住的，proto/迁移/缓存/配置快照的增量兼容性也都处理得比一般新功能干净。

但**部署闭环没有真正走通**：配对成功 ≠ 连接器在线，而安装脚本、配对对话框、甚至仓库自带的 `scripts/tunnel-smoke.sh` 都没有把「让某个边缘成为 ingress」这一步串起来；同时连接器**连不上控制面时默认日志级别下什么都不打**，边缘侧也**没有会话活性判定**（心跳缺失、`idle_timeout` 空转、CP 侧无 keepalive），故障会以「控制台显示在线 + 数据面黑洞」的形式存在。再加上一条**必然让 CI rustls 腿编译失败**的测试 target 门禁问题，当前状态不建议直接发布。

---

## 发现（按严重度）

### S1 [阻断] 新 crate 的集成测试让 CI 的 rustls 腿必然编译失败

- **证据**
  - `.github/workflows/ci.yml:210`：`cargo clippy --locked --no-default-features --features=tls-rustls,full --all-targets --all -- --deny=warnings`
  - `.github/workflows/ci.yml:220`：`cargo nextest run --locked --workspace --no-default-features --features=tls-rustls,full --no-fail-fast`
  - `pingwaf-tunnel/src/lib.rs:17-18`：`#[cfg(feature = "connector")] pub mod client;`
  - `pingwaf-tunnel/tests/data_path.rs:10`：`use pingwaf_tunnel::client::{Connector, ConnectorConfig, IngressEndpoint};`（**没有** `#![cfg(feature = "connector")]`）
  - `pingwaf-tunnel/Cargo.toml`：`default = ["connector"]`，而 `[workspace.dependencies] pingwaf-tunnel = { path = ..., default-features = false }`（`Cargo.toml:428`）——除本 crate 的 bin 外**没有任何成员**打开 `connector`。
  - `git status`：`.github/workflows/ci.yml` **未被本次功能修改**（tunnel crate 只是加进了 workspace members）。
- **实测**：`cargo check --locked -p pingwaf-tunnel --no-default-features --tests` →
  ```
  error[E0432]: unresolved import `pingwaf_tunnel::client`
    --> pingwaf-tunnel/tests/data_path.rs:10:21
  note: found an item that was configured out  (lib.rs:17)
  exit 101
  ```
- **影响/触发条件**：任何一次 push/PR 都会让 `rustls` job 红；`--all-targets --all` 会构建所有成员的 test target，`--no-default-features` 是全局的，`connector` 关闭 → 测试文件引用了被 cfg 掉的模块。这是「新 crate 是否进入 CI」这条要求的直接反例：crate 进了 workspace，但它的测试目标没有随 feature 矩阵调整。
- **修复建议**：在 `tests/data_path.rs` 首行加 `#![cfg(feature = "connector")]`，或在 `pingwaf-tunnel/Cargo.toml` 加
  ```toml
  [[test]]
  name = "data_path"
  required-features = ["connector"]
  ```
  并顺手把 tunnel 加进 `ci.yml` 的 `release-binary` job（现在只构建 `pingwaf` / `pingwaf-agent`），避免「发布产物无 CI 编译验证」。

---

### S2 [高] 部署闭环断裂：配对成功 ≠ 连接器在线，安装脚本与配对对话框都不说这件事

- **证据**
  - `pingwaf-server/src/tunnel_policy.rs:135-154`（`ingress_endpoints`）：只有 `agents.tunnel_ingress_addr` **和** `agents.tunnel_cert_sha256` 同时非空的行才会成为 ingress。
  - 全仓 `tunnel_ingress_addr` 的写入点只有 `pingwaf-server/src/api/agents.rs:622`（`PATCH /api/v1/agents/{id}`，运维手填）——**没有任何自动推导**（`persist_tunnel_state` 只写 `tunnel_listener_addr`，`control_plane.rs:3678`）。
  - `install.sh:1130-1140`：pair 成功即 `success "Paired"`；`install.sh:1181`：`systemctl enable --now` 成功即 `success "Service ... is running"`；`install.sh:1198`：`"The tunnel is paired. Bind an origin pool to it..."`。**没有任何一处检查 `pair` 返回的 ingress 列表是否为空**，也不检查 `status`。
  - `web/src/pages/tunnels/TunnelsTab.tsx:632-656`：配对对话框只有命令 + 「token 只显示一次」，没有「需要先在某个边缘设置 Tunnel ingress」的提示。
  - 相对好的一点：tunnel 详情面板在 `sessions.length === 0` 时已经会显示 `noIngressHint`（`TunnelsTab.tsx:417-428`，文案见 `web/src/i18n/locales/{en,zh}/common.json:3248`），但**前提是运维先点开那条 tunnel**，且 `pair` 刚成功时 session 必然为空，提示与「刚装好」的语义混在一起。
  - `pingwaf-server/src/api/tunnels.rs:586-596`（`pairing_command`）：控制台生成的命令是
    `curl ... | sudo bash -s -- --mode tunnel --server-url {server_url} --token {token}`——**缺 `--server-ca-cert`**。控制面 gRPC 默认是自签 TLS（`install.sh:820-828` 自己也在警告这一点），`pair.rs:182-184` 在没有 CA 时回落到 webpki 公共根，自签证书必然 `UnknownIssuer`。也就是说：**默认部署下，控制台给的那条命令照抄必失败**。
- **影响/触发条件**：全新部署，控制台建 tunnel → 复制命令 → 装完看到 `✓ Paired` + `✓ Service running` → 隧道实际永远连不上（connector 日志每 30s 一条 `no tunnel ingress configured or advertised yet`，`client/mod.rs:190-196`）。若同时缺 CA，则第一步就失败，而 `install.sh:1136` 的错误提示是「检查 --server-url/--server-ca-cert，并重新签发 token」——把「缺 CA」和「token 无效」混为一谈，且错误地建议重签 token（此时 token 根本没用掉）。
- **修复建议**
  1. `pair` 成功后解析/展示 ingress 数量：`0` 个时**不要**打印成功，而是输出「尚未有任何边缘声明 ingress，请在 Agents → [节点] → Tunnel ingress 填写公网 host:port」；`install.sh` 在 `enable --now` 之后跑一次 `status`，`live state: not running` 或 `sessions: (none)` 时以非零退出码告警（可加 `--allow-offline` 放宽）。
  2. `pairing_command` 在控制面 TLS 启用时自动带 `--server-ca-cert`（控制面已能导出该 PEM，`Settings → Control plane HTTPS`），或至少在对话框里给出带 CA 的第二种写法。
  3. 配对对话框增加一行「先决条件：某个边缘已设置 Tunnel ingress 并放通 9443」。
  4. `install.sh:1136` 的失败提示按错误类型分支（TLS / 凭据 / token 过期 / 部署开关关闭）。

---

### S3 [高] 仓库自带的端到端冒烟脚本按当前写法跑不通

- **证据**
  - `scripts/tunnel-smoke.sh:127-135`：`pair` 之后直接 `run`，**从未 PATCH `agents/{id}` 的 `tunnel_ingress_addr`**（全文件无 `agents`/`ingress` 字样）。
  - 因此 `pair_tunnel` 返回的 `ingress` 为空（`tunnel_policy.rs:135-154`）→ connector 的 `state.ingress` 与 `config.ingress` 都为空 → `client/mod.rs:190-196` 只打 warn、不建立任何 session。
  - `scripts/tunnel-smoke.sh:142-155`：等 30s 期望 200，必然超时 → `fail "the site did not answer 200 through the tunnel"`。
- **影响/触发条件**：任何人按 README/文档跑这条冒烟都会失败，且失败点看起来像「数据面坏了」，实际是少了一个控制面配置步骤。反过来说，这正好证明 S2 的链路**没有被完整走通过一次**。
- **修复建议**：在 `pair` 之前加
  ```bash
  agent_id="$(curl -fsS "$base/agents" "${auth[@]}" | python3 -c '...')"
  curl -fsS -X PATCH "$base/agents/$agent_id" "${auth[@]}" \
    -H 'content-type: application/json' -d "{\"tunnel_ingress_addr\":\"127.0.0.1:$TUNNEL_PORT\"}"
  ```
  并把该脚本接进 CI（`services: postgres` + 两个 release 二进制；否则至少加一个 `workflow_dispatch` job），否则它只是「本地一次性脚本」。

---

### S4 [高] 连接器连不上控制面时，默认日志级别下**完全没有日志**

- **证据**
  - `pingwaf-tunnel/src/client/mod.rs:510-528`（`control_plane_loop`）：失败分支是
    ```rust
    Err(error) => { debug!(target: "pingwaf::tunnel", error = %error, retry_in_secs = backoff.as_secs(), "tunnel control-plane connection failed"); }
    ```
  - `pingwaf-tunnel/src/main.rs:148-153`：默认 `EnvFilter::new("info")`；systemd 单元（`install.sh:1151-1175`）也没有设置 `RUST_LOG`。
  - 对照：连边缘失败是 `warn!`（`client/mod.rs:247-258`）。
- **影响/触发条件**：控制面不可达 / 证书错 / token 被吊销 / 控制面重启。`journalctl -u pingwaf-tunnel` 里**只有** `tunnel connector starting`，然后一片安静；运维唯一的判断依据是控制台「Connector offline」。这是本功能最主要的失败模式，却是唯一被打到 debug 的。
- **修复建议**：改为 `warn!` 并对重复失败做速率限制（首次 + 每 N 次或每 5 分钟一次，`backoff` 已经是现成的节流变量）；同时在 `status` 的 `RuntimeStatus` 里加 `last_error`/`last_connected_at`，让 `pingwaf-tunnel status` 能回答「上次成功是什么时候」。

---

### S5 [高] 没有会话活性判定：心跳缺失、`idle_timeout` 空转、CP 侧无 keepalive → 「显示在线 + 数据面黑洞」

- **证据**
  - `pingwaf-tunnel/src/protocol.rs:76-90`：`TunnelSettings { max_streams, idle_timeout_secs, heartbeat_secs }`。
  - 全仓 grep：`idle_timeout` 只出现在 proto/缓存/CLI 传递（`client/mod.rs:578`、`pair.rs:86`、`cache/mod.rs`），**没有任何执行点**；`session.rs` 只用 `max_streams`（`session.rs:121`）。→ 设置页里「idle timeout」是一个死开关。
  - `pingwaf-tunnel/src/server.rs:359-420`（边缘 `control_loop`）：只在 `shutdown.changed()` 或读到帧时推进，**没有读超时**；`session.rs:115-139` 的 `open_stream` 只有 15s 打开超时（`session.rs:22`），没有数据面空闲超时。
  - yamux 固定 `0.14.1`（`Cargo.toml:532`），该版本无 keepalive API（`~/.cargo/registry/.../yamux-0.14.1/src` 无 keepalive），两边都用 `yamux::Config::default()`。
  - 控制面：`pingwaf-server/src/grpc/control_plane.rs:919-962` 的驱动任务只在 `inbound.next()` 返回时动作，没有心跳超时；`pingwaf-server/src/lib.rs:336` 起 `tonic::transport::Server::builder()` **未配置** `http2_keep_alive_interval`。
  - 在线状态判定：`pingwaf-server/src/api/tunnels.rs:608,638` → `connector_online: online.contains_key(&row.id)`，即「控制面内存里有没有这条流」，与 `last_seen_at` 无关。
- **影响/触发条件**：连接器主机断电 / NAT 表项过期 / 中间设备静默丢包（TCP 未 RST）。此时：
  - 边缘侧 session 与 bridge 一直挂着（端口不释放），`bridge_addr` 继续返回端口 → pingora 把请求投进一个黑洞，每个请求白等 15s 才失败（`session.rs:22`），且**不会**切到「无上游、快速 502」的正确语义；
  - 控制面侧流还在 → 控制台「Connector online」、`last_seen_at` 停留在最后一次心跳，最长可维持 TCP 保活超时（Linux 默认 ~2h11m）；
  - 这期间对该 tunnel 的 revoke/disable 推送会静默失败（`tunnel_registry.rs:push` 返回 false，调用方基本不检查）。
- **修复建议**：三条都要做，缺一条就留一个黑洞窗口。
  1. 边缘 `control_loop` 增加「超过 `3 × heartbeat_secs` 未收到 Heartbeat 即判定失联」，主动 `Session::close(Drain{0})` + `detach_session`（同时让 `bridge_addr` 变 None）。
  2. 真正实现 `idle_timeout_secs`（数据流空闲即关闭），或把它从 proto/设置页删掉——现在它是「配置了但不生效」，比没有更糟。
  3. 控制面 `tunnel_control` 加心跳超时；`tonic` server 配 `http2_keep_alive_interval`；`connector_online` 叠加 `last_seen_at` 新鲜度（例如 `now - last_seen > 3×heartbeat` 即渲染 offline）。

---

### S6 [中] Re-pair / 凭据轮换不会踢掉在线会话；重跑 install.sh 轮换了凭据却不重启服务

- **证据**
  - `pingwaf-server/src/grpc/control_plane.rs:786-809`（`pair_tunnel`）：写入新 `credential_sha256` → `push_config_to_all`（把新摘要推给边缘），但**没有** `notify_tunnel_connectors(.., Some("re-paired"))`。
  - 已建立的 `TunnelControl` 流不会被中断（`tunnel_control` 只在开流时校验一次，`control_plane.rs:857-864`），`TUNNEL_CONNECTORS` 里旧条目继续有效 → 控制台仍显示 online，控制面继续往旧流推配置。
  - 边缘侧凭据来自新 bundle → 旧 connector 的**数据面**握手被拒（`server.rs:252-265`）。
  - `install.sh:1130-1140` 每次 `--mode tunnel` 都重新 `pair`（`--token` 是强制的，`install.sh:811`），而 `install.sh:1181` 用 `systemctl enable --now`——对**已在运行**的单元不会重启，新凭据永远不会被进程读入。
  - 文档承诺与之不符：`docs/user-guide.md`「Re-pair … the running connector is disconnected」。
- **影响/触发条件**：任何「重签 token 后重跑安装脚本」的升级/轮换操作。结果是最坏组合：**控制台 online + 数据面全挂 + 无人被告知**，直到有人手动 `systemctl restart pingwaf-tunnel`。
- **修复建议**：`pair_tunnel` 末尾对已在线会话推 `Revoked`（`notify_tunnel_connectors(&self.db, tunnel_id, Some("re-paired"))`）；`install.sh` 在 `enable --now` 之后，若单元已处于 active 则显式 `systemctl restart`（或先 `systemctl stop` 再 start），并把「凭据已轮换」写进输出。

---

### S7 [中] 边缘侧两类启动失败都不可见：bridge 绑定失败只 warn，监听器绑定失败会让心跳字段「消失」

- **证据**
  - `pingwaf-tunnel/src/registry.rs:111-123`：`TcpListener::bind(("127.0.0.1", 0))` 失败只 `warn!` 并 `return`，`attached` 保持 false；随后 `src/pingwaf.rs:1218-1228` 把该 pool `continue` 掉——站点变成「无上游」，控制面与 UI 无任何字段反映。
  - `src/pingwaf.rs:954-982`（`start_tunnel_listener`）：`TunnelCertificate::load_or_generate` 或 `TunnelAcceptor::bind` 失败 → `error!` + `return None`，**不安装 runtime**。
  - `pingwaf-agent/src/client/mod.rs`（心跳）：`tunnel_listener: pingwaf_tunnel::runtime().map(...)` —— runtime 不存在时字段为 `None`；`control_plane.rs:3664-3672` 把 `None` 与 `active=false` 同样处理成「清空 listener 地址」。
- **影响/触发条件**：`tunnel_addr` 配了但 9443 被占用 / 权限不足 / 证书目录不可写。运维在控制台看到的是「Tunnel listener: off」（与「没配置」完全一样），只有 `journalctl -u pingwaf` 里一条 error。对「配置了却没起来」这种最该告警的状态，系统选择了静默降级。
- **修复建议**：`start_tunnel_listener` 失败时也 `install_runtime(TunnelRuntime { listener_addr: None, last_error: Some(msg), .. })`；proto 的 `TunnelListenerStatus` 增加 `optional string error`（向后兼容），控制台在「配置了 `tunnel_addr` 但 `active=false`」时显示红色并给出错误文本。bridge 绑定失败同样需要一个计数字段（例如 `tunnel_bridge_failures`）或至少 `warn!` 升级为每 N 次汇总一次 error。

---

### S8 [中] `tunnel_sessions` 的写入模式：每心跳 delete+insert、主键每轮重建、时间未夹取、唯一索引可被并发违反

- **证据**
  - `pingwaf-server/src/grpc/control_plane.rs:3684-3714`（`persist_tunnel_state`）：`delete_many(agent_id)` 后逐条 `insert`，**不在一个事务里**；`id: Set(Uuid::new_v4())` 每轮换新主键；`connected_at` 直接取 agent 上报的 `from_timestamp`（对比 `sample_time` 对主机采样做了窗口夹取，`control_plane.rs:2935-2943`，这里没有）。
  - `pingwaf-server/src/migration/m20240101_000106_tunnel_sessions.rs:82-89`：`(tunnel_id, agent_id)` **唯一索引**；两条心跳流交错（agent 快速重连、旧流的 task 未退出）时 delete 与 insert 会互相踩，冲突只会打一条 warn（`3711-3713`）。
  - 无外键、无级联；`mark_offline`（`control_plane.rs:2952-2981`）删 session 行，但**不清** `agents.tunnel_listener_addr` / `tunnel_cert_sha256`。
  - 表无 TTL/清理任务（对比 `host_samples` 有保留期）。
- **影响/触发条件**：N 个 agent × M 个 session，每 30s 重写 2N 条语句（写入放大 + 短暂「0 session」闪烁）；agent 时钟偏移会让 `connected_at` 永久错乱（UI 的 uptime 无意义）；agent 长期离线后 `agents.tunnel_*` 残留旧地址/旧指纹，而 `ingress_endpoints` 只看 `tunnel_ingress_addr`+`tunnel_cert_sha256`，会把一个**已下线边缘的旧指纹**继续发给所有 connector（重装过该边缘的 connector 会一直 pin 失败）。
- **修复建议**：改成 `ON CONFLICT (tunnel_id, agent_id) DO UPDATE`（SeaORM `on_conflict`）并用稳定主键；`connected_at` 走 `sample_time` 式夹取；`mark_offline` 里一并把 `tunnel_listener_addr`/`tunnel_cert_sha256` 置 NULL（保留 `tunnel_ingress_addr`）；加 FK 到 `agents`/`tunnel_connectors`（`ON DELETE CASCADE`）；把 `tunnel_sessions` 纳入既有的过期清理任务。

---

### S9 [中] 每个 agent 的 RuleBundle 都携带**全部** tunnel（含其他租户的内网 target 与凭据摘要）

- **证据**
  - `pingwaf-server/src/tunnel_policy.rs:167-190`（`bundle_tunnels(db)`）：`tunnel_connectors::Entity::find().all(db)`，**无任何可见性过滤**；`targets_by_tunnel` 同样全量。
  - `pingwaf-server/src/grpc/config.rs`（`build_rule_bundle`）：`let (tunnels, tunnel_settings) = crate::tunnel_policy::bundle_tunnels(db).await?;` 直接放进**每一个** site bundle。
  - 对照：REST 层做了租户过滤（`pingwaf-server/src/api/tunnels.rs` 的 `visible_tunnel_ids`），说明「可见性」是被认可的语义，只是 bundle 没跟。
  - 这些字段还会落进 agent 的磁盘缓存（`pingwaf-agent/src/cache/mod.rs` 的 `tunnels` → `/var/lib/pingwaf/cache/sites.json`）。
- **影响/触发条件**：多租户部署下，A 租户的边缘（或被攻陷/被误配的 agent）能读到 B 租户全部 tunnel 的**内网 host:port 清单**和凭据 SHA-256。凭据本身是 32 字节随机值的摘要，不可逆，不能直接利用；但内网拓扑属于侦察情报，且违背了 REST 层已建立的隔离约定。
- **修复建议**：`bundle_tunnels` 按「该 agent 可见的 site 所绑定的 tunnel」过滤（`targets_by_tunnel` 已有 pool→tunnel 映射，反查即可）；如担心多一次查询，可沿用 `build_rule_bundle` 里已有的 `visible` site 集合。

---

### S10 [中] 边缘隧道证书指纹变更（重装/清缓存/迁移主机）不会推送给 connector

- **证据**
  - `pingwaf-tunnel/src/cert.rs:32,34`：`VALIDITY_DAYS = 3650`、`RENEW_BEFORE_DAYS = 30` → 正常生命周期内**几乎不会**轮换（这点是好事，见「已验证 OK」）。
  - 但指纹变化只在 `persist_tunnel_state` 里写库（`control_plane.rs:3679`），而推送给 connector 的触发点只有：agent 的 ingress 地址被 PATCH（`api/agents.rs:636`）、tunnel CRUD/设置变更（`api/tunnels.rs:294,328,362,402,500`）。**指纹变化本身不触发任何推送**。
  - connector 只在控制面主动下发 `Config` 时刷新 ingress 列表（`client/mod.rs:551-594`），自身不会定期重取。
- **影响/触发条件**：边缘重装 / `rm -rf /var/lib/pingwaf/cache/tunnel` / 迁移到新主机 → 新指纹，connector 仍 pin 旧指纹 → `TLS handshake ... failed`（`client/mod.rs:270-272`），**永久**重连失败，直到有人改一次 tunnel 设置或重启 connector。`docs/user-guide.md` 里「a changed fingerprint is picked up by the connector on its next config refresh」这句不成立——没有东西会触发那次 refresh。
- **修复建议**：`persist_tunnel_state` 检测到 `tunnel_cert_sha256` 变化时调用 `notify_all_tunnel_connectors`（同一 agent 的指纹变了就重推）；或让 connector 在连续 N 次 TLS 失败后主动重开一次 `TunnelControl` 取最新配置。

---

### S11 [中] `pingwaf-tunnel status` 的信息量不足以回答「真的通了吗」

- **证据**
  - `pingwaf-tunnel/src/main.rs:256-340`（`status`）：读 `--status-file`（默认 `/var/lib/pingwaf/tunnel/status.json`），内容为 `run` 每 10s 写入的 `{updated_at, tunnel_id, sessions, targets, revoked}`（`main.rs:229-242`、`342-371`）。
  - `RuntimeStatus::store` 用 `std::fs::write`（非原子，`main.rs:370`），`load` 把解析失败映射成 `Ok(None)`（`main.rs:360`）→ 读到半截 JSON 时 `status` 会打印 **`live state: not running`**（`main.rs:333-336`），即把「正在运行」误报成「没运行」。
  - 没有「上次错误」「上次成功连到边缘的时间」「当前每条 ingress 的连接状态」，也不校验「控制面凭据还有效吗」。
- **影响/触发条件**：`install.sh:1194` 把 `status` 作为唯一的验收命令推荐给运维；抖动窗口内它可能给出与事实相反的结论，且无法区分「没运行 / 在跑但连不上控制面 / 在跑但连不上边缘 / 边缘拒了凭据」。
- **修复建议**：`store` 改成同目录临时文件 + `rename`（仓库里 agent 缓存已有 `persist::write_atomic` 的成熟做法）；`load` 区分「文件不存在」与「解析失败」；`RuntimeStatus` 增加 `last_error`、`control_plane_connected_at`、每 ingress 的 `{endpoint, state, last_error}`；`status` 在「进程未运行」时给出退出码 2，便于 systemd/监控区分。

---

### S12 [低] `max_targets_per_tunnel` 在 bundle 路径上静默截断

- **证据**：`pingwaf-server/src/tunnel_policy.rs:176-179`（`bundle_tunnels`）直接 `targets.truncate(limit)`，**无 warn**；对照 `targets_for_tunnel`（`:117-125`）有 `warn!`。
- **影响/触发条件**：一个 tunnel 绑定的 pool 节点数超过上限（默认 256）时，超出的 target 永远不会下发到边缘 → 对应 pool 在这些边缘上「无上游」→ 503，而控制台 targets 列表（同样截断）看不出少了谁。
- **修复建议**：`bundle_tunnels` 同样 `warn!` 并在 `TunnelView` 里返回 `targets_truncated: bool`，UI 给出提示。

---

### S13 [低] `--dry-run` 在 tunnel 模式下需要真实 token 与可读 CA，且会打印一个不存在的 macOS 资产

- **证据**
  - `install.sh:811`：`--mode tunnel` 缺 `--token` → `fatal`，发生在 `install.sh:867-871` 的 dry-run 分支**之前**。实测：`./install.sh --mode tunnel --server-url https://10.0.0.5:9090 --dry-run` → `exit 1`。
  - `install.sh:829-831`：`--server-ca-cert` 不可读同样在 dry-run 之前 fatal。
  - `install.sh:885` 的「Linux only」fatal 也在 dry-run 之后；实测在 macOS 上 dry-run 打印 `asset: pingwaf-tunnel-darwin-arm64.tar.xz`（该资产不存在）。
- **影响/触发条件**：想在变更前 review 计划（或写进 CI 做参数校验）时，必须先拿到一次性 token，token 还有 30 分钟 TTL；macOS 上 dry-run 结论与实际执行结论矛盾。
- **修复建议**：把 `--token`/CA 可读性校验移到 dry-run 之后（dry-run 只校验**格式**），或在 dry-run 汇总里用 `token: (required, not provided)` 表达；平台支持性检查提前到 dry-run 之前。

---

### S14 [低] tunnel 模式跳过了安装脚本的升级/回滚/卸载/备份指引

- **证据**：`install.sh:1205-1207` 在 `install_tunnel_connector` 之后直接 `exit 0`，而通用收尾块（升级/回滚/备份/卸载说明，`install.sh:1896-1913`）在它之后。
- **影响/触发条件**：tunnel 是唯一「凭据在配置文件里」的模式，恰恰最需要「备份 `/etc/pingwaf/tunnel.toml`（含凭据）/ 卸载前先 revoke」的提示，却一条都没有。运维手册缺失会直接导致「重装 = 隧道全挂」。
- **修复建议**：为 tunnel 模式单独打印一段收尾：备份 `tunnel.toml` 与 `tunnel-ca.pem`、升级方式（先 revoke 再 re-pair 或 `--no-systemd` + 手动 restart）、卸载顺序（`systemctl disable --now` → 控制台 Revoke → 删文件）。

---

### S15 [低] 手工 `pair` 以 root 运行时生成 `0600 root:root`，systemd 单元（`User=pingwaf`）读不到

- **证据**
  - `pingwaf-tunnel/src/main.rs:117-148`（`TunnelFile::store`）：临时文件 `mode(0o600)` + rename，**不做属主/组调整**。
  - `install.sh:1151-1175` 的单元是 `User=pingwaf` / `Group=pingwaf`；`install.sh:1138-1139` 靠 `chown root:pingwaf` + `chmod 0640` 补救——但**只在这条安装路径上**。
  - `docs/deployment.md:523-531` 与 `pingwaf-tunnel/README.md` 的手工流程是 `pingwaf-tunnel pair --config /etc/pingwaf/tunnel.toml ...`（写 `/etc` 需要 root），随后 `run`。没有任何一处提示属主问题。
- **影响/触发条件**：按文档手工部署（或 re-pair 时手工跑一次 `pair`）→ 配置文件变成 `0600 root:root` → 服务以 `pingwaf` 启动即 `cannot read /etc/pingwaf/tunnel.toml: Permission denied` → `Restart=on-failure` 每 5s 重启一次。
- **修复建议**：`pair` 在检测到 `geteuid()==0` 时把文件 `chown` 到 `pingwaf:pingwaf`（或读取父目录属主组）并设 `0640`，并打印一行说明；文档补上 `sudo chown root:pingwaf /etc/pingwaf/tunnel.toml && sudo chmod 0640 ...` 的等价说明。

---

### S16 [低] CI 对 connector 的覆盖仍有两个洞

- **证据**
  - `.github/workflows/ci.yml:144`：openssl 腿的 clippy 是 `cargo clippy --locked --all-targets --features full -- -D warnings`，**没有 `--all`/`--workspace`** → 只 lint 根包；workspace 成员（含 `pingwaf-tunnel`）只在 rustls 腿被 lint（`:210` 有 `--all`），而那条腿现在本身就是红的（S1）。`Makefile:14` 的本地命令有 `--all`，与 CI 不一致。
  - `ci.yml` 的 `release-binary` job 只构建 `pingwaf` / `pingwaf-agent`，不构建 `pingwaf-tunnel`；`release.yml` 是唯一编译它的地方（`:333`），即「发布时才第一次编译这个 crate」。
  - `scripts/tunnel-smoke.sh` 未被任何 workflow 引用。
- **影响/触发条件**：connector 的 clippy 门禁事实上只挂在一条（当前失败的）腿 + 发布流水线上；`unwrap_used = "deny"` 这类 lint 对 `pingwaf-tunnel` 根本不生效（该 crate 没有 `[lints] workspace = true`，`Cargo.toml:41` 的 `[lints.clippy]` 只作用于根包）。
- **修复建议**：`:144` 补 `--all`；`release-binary` job 增加 `cargo build --locked --release -p pingwaf-tunnel --bin pingwaf-tunnel`；把 smoke 脚本挂到一个带 postgres service 的 job 或 nightly。

---

### S17 [低] 请求路径上的阻塞 bind 与每请求 O(tunnels×targets) 扫描

- **证据**
  - `pingwaf-tunnel/src/registry.rs:111`：`std::net::TcpListener::bind`（同步阻塞调用）在 `bridge_addr` 里执行，而 `bridge_addr` 来自配置构建/请求路径（`src/pingwaf.rs:910-921`、`:1205-1220`）。
  - `pingwaf-tunnel/src/registry.rs:648-664`（`upstream_label`）：遍历**所有** bridge 做端口匹配，持读锁；被访问日志路径调用。
- **影响/触发条件**：fd 接近上限时 bind 会慢；大量 `(tunnel,target)` 时每条访问日志的标签解析都是线性扫描（默认关闭时才无影响）。
- **修复建议**：bridge 绑定放到 attach 会话时（已有路径）而非首次请求时；`upstream_label` 用 `HashMap<u16, (tunnel, target)>` 反查。

---

### S18 [低] `rtt_ms` 恒为 0，UI 上的 RTT 永远不会显示

- **证据**：`pingwaf-tunnel/src/client/mod.rs:645-648`：`ControlFrame::Heartbeat { streams_active, rtt_ms: 0 }`（硬编码 0）；`session.rs:162-164` 的 `record_rtt` 只被这个 0 喂；UI 在 `> 0` 时才渲染（`web/src/pages/tunnels/TunnelsTab.tsx:431`）。
- **影响/触发条件**：`TunnelSessionReport.rtt_ms` 与 `tunnel_sessions.rtt_ms` 是死字段，排障时看不到「边缘↔连接器」的时延。
- **修复建议**：在 `HeartbeatAck` 上回带时间戳（或让 connector 记录 ack 往返）计算 RTT；否则删掉该字段与 UI 渲染，避免运维误以为「RTT=0 说明链路很好」。

---

### S19 [低] 边缘重启导致的「干净断开」会以 1s 间隔重连（无抖动窗口）

- **证据**：`pingwaf-tunnel/src/client/mod.rs:235-263`（`session_loop`）：`run_session` 返回 `Ok(())`（含边缘发 `Drain` 主动断开，`client/mod.rs:675-682`）时把 `backoff` 重置为 `BACKOFF_MIN`（1s）并打一条 `info!`。
- **影响/触发条件**：边缘滚动重启 / 策略变更触发 Drain 时，N 个 connector 同时以 1s 间隔重连（有 ≤1s 抖动，`client/mod.rs:262`），边缘刚起来就被打一波握手；日志里每个 ingress 每秒一条 info。
- **修复建议**：对「建立后 X 秒内即断开」也施加退避（不要无条件重置 backoff），并把该日志降为 debug。

---

## 已验证 OK 的部分

1. **发布资产一致性**（这是最容易出错的地方，实际是对的）：`release.yml:336-354` 打包目录 `pingwaf-tunnel-${plat}-${arch}/`、内部二进制 `pingwaf-tunnel`、`tar.xz`/`tar.gz` 双格式 + `.sha256` sidecar；`install.sh:623-629`（`asset_prefix`）、`:939-954`（`verify_archive_members` 前缀校验）、`:1040`（按 `ARCHIVE_BINARY` 精确查找）与之严格对齐。attestation（`release.yml:372-381`）与上传清单（`:407-410`）都包含 tunnel 四个文件。
2. **安装脚本的资产校验链**：sha256 sidecar 必需且格式校验（`install.sh:997-1003`）、归档成员路径逃逸检查（`:948-953`）、`--version` 冒烟（`:1051-1057`）、agent 归档的 `edge` 标记校验（`:1061-1068`）——tunnel 走的是同一条链。
3. **systemd 单元**：`Type=simple` + `User/Group=pingwaf` + `NoNewPrivileges` + `PrivateTmp` + `ProtectSystem=strict` + `ReadWritePaths=${DATA_DIR}` + `LimitNOFILE=65536`（`install.sh:1151-1175`）；`Restart=on-failure` 与「被吊销时以 0 退出」的语义一致（`main.rs` 在 revoke 时返回 Ok）。边缘侧单元同样有 `LimitNOFILE=65536`（`install.sh:1606`），fd 预算对「多 target」是够的。
4. **凭据处理**：数据库与 bundle 只存/只传 SHA-256（`m20240101_000105`、`tunnel_policy.rs:183`），常量时间比较（`protocol.rs::credential_matches`），pair 时旧凭据立即失效，pairing token 一次性且带 TTL（`control_plane.rs:758-798`），限流复用 agent 注册的 per-IP 限流（`:736-744`）。tunnel 配置只经 TLS 传输，明文凭证不出 connector。
5. **边缘 TLS 固定**：`verify.rs` 用固定指纹做 `ServerCertVerifier`，空/畸形指纹直接报错而非「接受任意证书」（`verify.rs:39-60`），并额外校验 leaf 有效期（`:96-104`）；ALPN 固定（`server.rs:88`），握手与 hello 都有 10s 超时（`server.rs:39-41`），拒绝路径先写 `Rejected` 再关（`server.rs:326-338`），不会让对端只看到裸 EOF。
6. **证书生命周期**：`VALIDITY_DAYS=3650` + `RENEW_BEFORE_DAYS=30`（`cert.rs:32-34`），证书持久化在 cache 目录、按剩余有效期决定是否重签，正常情况下**十年内不需要轮换**——所以「轮换导致全线 pin 失败」不是现实风险（S10 只在重装/清目录时成立）。
7. **容量与并发保护**：每 IP 握手限流（`server.rs:43-44,500-529`）、控制帧队列上限 64、开流队列 1024（`server.rs:46-48`）、`max_streams` 用 lease 精确计数（`session.rs:115-139`）、开流 15s 超时、连接器侧 target 连接 10s 超时（`client/mod.rs:42`）。
8. **向后兼容**：proto 全部是新增字段/新增 RPC（`AgentHeartbeat.tunnel_listener=25` 为 `optional`、`tunnel_sessions=26` 为 repeated、`RuleBundle.tunnels=34`、`tunnel_settings=35` 为 optional、`UpstreamConfig.tunnel_id=14` 为空即历史行为）；旧 CP + 新 agent → `tunnels` 空、`tunnel_settings` None → 边缘无 bridge、沿用内置默认；新 CP + 旧 agent → 未知字段被忽略（**但见下方「混合版本」提示**）。
9. **缓存持久化**：新增字段全部 `#[serde(default)]`（`pingwaf-agent/src/cache/mod.rs:125-134`、`:1296-1300`），未破坏既有格式版本/CRC 校验链；tunnels 是「全量覆盖」语义，删除能一次收敛。
10. **配置版本/备份目录**：`config_catalog.rs:239`（`tunnel_settings` 进 GLOBAL）、`:305`（`tunnel_connectors` 进 DEPLOYMENT，`secrets = ["credential_sha256","pairing_token_hash"]`）；`tunnel_sessions` 作为运行态报告被正确排除在快照之外；`site_upstream_pools.tunnel_id` 是列级新增，自动随站点表进快照。
11. **迁移质量**：`if_not_exists` + `ON CONFLICT DO NOTHING` 幂等，`ON DELETE SET NULL` 保证删 tunnel 后 pool 退回直连（`m20240101_000105`），down 的删除顺序正确；`(tunnel_id,agent_id)` 唯一索引 + `agent_id` 单列索引与「按 agent 删、按 tunnel 查」的访问模式匹配。
12. **控制面推送注册表**：`tunnel_registry.rs` 用 generation 防止「旧流收尾把新流注销」，`push` 找不到活流时明确返回 false（不假装成功）。
13. **UI 状态模型**：`connector_online`（控制面流）、`sessions`（agent 心跳报告）、`paired`（是否有摘要）三个状态分开渲染（`api/tunnels.rs:619-645`、`TunnelsTab.tsx:413-431`），与 e2e 断言一致；`tunnel_ingress_addr` 在 agent 详情页可编辑并有 `host:port` 校验（`api/agents.rs:244-256`）。
14. **e2e 覆盖**：`e2e/specs/tunnel.spec.ts` 覆盖建/改名/禁用/重签/吊销/删除与 pool 绑定持久化，断言了「Pending pairing」与「Connector offline」不混同。

---

## 建议补充的运维文档

1. **一条真正闭环的「从零到有流量」清单**（现在散落在 deployment / user-guide 两处，且顺序不直观）：
   `边缘：tunnel_addr + 防火墙 9443 → Agents 详情页填 Tunnel ingress（公网 host:port）→ 控制台建 tunnel → 在私有网主机跑带 --server-ca-cert 的安装命令 → pingwaf-tunnel status 看到 sessions 非空 → 绑定 pool → curl 验证`。
   每一步给一条**可复制的验证命令**。
2. **排障命令清单**（现在只有 `journalctl -u pingwaf-tunnel`）：
   - `openssl s_client -connect <cp>:9090 -servername <cp> -alpn h2`（控制面 TLS）
   - `openssl s_client -connect <edge>:9443 -alpn pingwaf-tunnel/1`（或文档里写清 ALPN 值）与 `openssl x509 -noout -fingerprint -sha256` 对照控制台的指纹
   - `curl -H 'host: <site>' http://<edge>:80/`（数据面）
   - `ss -ltnp | grep 127.0.0.1`（边缘上每个 target 一条 bridge 端口，用来确认「有 session」）
   - `systemctl show pingwaf-tunnel -p LimitNOFILE,Restart,ExecStart`
3. **失败模式速查表**（每种给出「控制台看到什么 / 日志看到什么 / 怎么修」）：
   控制面不可达、CA 未配、token 过期、凭据被吊销、边缘未设 ingress、边缘 9443 未放通、指纹不符（重装）、target 从连接器侧不可达、fd/端口耗尽、边缘 `tunnel_addr` 未开。
4. **轮换与撤销的标准作业程序**：何时该 Re-pair、Re-pair 之后必须 `systemctl restart pingwaf-tunnel`（当前不 restart 就是 S6）、Revoke 的生效时间与对在途请求的影响（503）、备份/恢复 `tunnel.toml`（含凭据）与 `tunnel-ca.pem`。
5. **扩容多边缘**：一个 connector 会连所有 ingress（`client/mod.rs:181-190`），新增边缘只需在边缘开 `tunnel_addr` + 填 ingress，connector 无需改动；但要写清「同一 tunnel 在多边缘 = 每个边缘各自一条 session、各自一套 bridge 端口」以及边缘侧 fd 预算公式（≈ targets × 1 + 并发连接数）。
6. **混合版本矩阵**：新 CP + 旧 agent 时，绑定了 tunnel 的 pool 会被旧 agent 当成**直连**去拨内网地址（`UpstreamConfig.tunnel_id` 被忽略），表现为超时而不是明确报错——升级顺序应为「先 agent 后 CP 建 tunnel」，并给一个检查 SQL/页面。
7. **容量与限制说明**：`max_targets_per_tunnel`（静默截断）、`max_streams_per_session`、`heartbeat_seconds`、`idle_timeout_seconds`（当前不生效，要么实现要么在文档里标注「预留」）。

---

## 复现命令

```bash
cd /Users/shuaizeng/Documents/work/newapi/pingwaf

# 1) install.sh 语法
bash -n install.sh && echo OK

# 2) tunnel 模式 dry-run（注意：必须给 --token，否则在 dry-run 之前就 fatal）
./install.sh --mode tunnel --server-url https://10.0.0.5:9090 --token t --dry-run

# 3) S1 的决定性证据（rustls 腿的 feature 组合下编译测试目标）
cargo check --locked -p pingwaf-tunnel --no-default-features --tests
#   -> error[E0432]: unresolved import `pingwaf_tunnel::client`
#      pingwaf-tunnel/tests/data_path.rs:10:21
#   -> exit 101

# 4) connector 本体可以编译（说明问题只在测试目标/feature 矩阵）
cargo check --locked -p pingwaf-tunnel --bins
```

---

## 附：本次评审未覆盖 / 建议下一轮补的

- 未跑 `cargo build --release`、`cargo nextest`、`make lint`（按要求避免耗时构建）；S1 用 `cargo check --tests` 精确命中，其余以阅读为准并标注了符号。
- 未在真实多租户环境验证 S9 的可见性影响（结论来自代码路径：`bundle_tunnels` 无过滤）。
- 未验证 pingora 侧对「上游消失」的健康检查/熔断表现（`src/pingwaf.rs:1218-1228` 的 `continue` 会让 pool 完全没有 peer，实际请求行为取决于 pingora 的 upstream 构建，建议用 S3 修好后的冒烟脚本实测「连接器断开 → 5xx 时延」）。
- 未审 `web/` 的 `tunnelContract.test.ts` 与 i18n 三语一致性细节（属 UX 评审范围，已有 `results/tunnel-review-ux.md`）。