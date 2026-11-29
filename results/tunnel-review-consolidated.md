# Tunnel 功能：多背景评审汇总与处置报告

> 评审对象：本轮新增的 Tunnel 功能（`pingwaf-tunnel` crate、控制面配对/策略、边缘回环桥接、控制台 Tunnels 页、安装/发布/文档）。
> 评审方式：4 个不同背景的评审 agent 并行只读评审 + 主线自审（上帝视角 / 使用视角），随后逐条处置并复验。
> 详细分报告：[security](tunnel-review-security.md) · [SRE](tunnel-review-sre.md) · [backend](tunnel-review-backend.md) · [UX](tunnel-review-ux.md)

## 1. 评审视角与结论

| 视角 | 背景 | 结论 | 关键发现（数量） |
| --- | --- | --- | --- |
| 安全架构 | 零信任接入 / cloudflared / PKI | **需修复后上线** | 16 条；设计层 1 条（凭据明文到达边缘）、实现层 1 条（本地白名单被绕过） |
| SRE / 运维 | 边缘网关运维 / 发布流水线 | **需修复后上线** | 19 条；CI 红灯 1 条、部署闭环 2 条、可观测性 2 条 |
| Rust 后端 | Tokio / Pingora / gRPC / SeaORM | **需修复后上线** | 21 条；会话生命周期 P0、配置分发 P0 各 1 条 |
| 产品 / UX | B2B 安全控制台 / 接入产品旅程 | **需打磨后发布** | 22 条；状态表达 P0 1 条、首次旅程落差 P0 1 条 |

四份报告的独立结论一致：**设计方向正确（connector 出站、边缘终止、回环桥接复用原请求链路、失败关闭意识好），但存在 3 个会直接打断正常业务/误导操作者的 P0，以及若干可观测性与一致性问题。** 本轮已全部修复 P0 与高危项，其余按"已知限制 + 后续计划"记录在案。

## 2. 本轮已修复（含证据与回归测试）

### 2.1 阻断级 / P0

| # | 问题 | 证据 | 修复 | 回归验证 |
| --- | --- | --- | --- | --- |
| 1 | **注册首包丢失隧道策略**：`update_from_site_config` 从不写 `tunnels`/`tunnel_settings`，新 agent 走 `GetSiteConfig` 注册路径时永远学不到隧道，连接器被 `Unauthenticated` 拒绝且不自愈 | `pingwaf-agent/src/cache/mod.rs`（rcu 前提取 + rcu 内写入） | 与 `site_policies` 同法提取/合并，注册路径也生效 | `the_registration_site_config_carries_the_tunnel_policy` |
| 2 | **重连拆桥**：旧会话 driver 退出时 `detach_session` 无条件拆掉该隧道**全部** bridge，刚接上的新会话在下一个 reload 前（≤5s）全部 `ECONNREFUSED` | `pingwaf-tunnel/src/registry.rs` | 仅当该隧道已无会话时才拆桥 | `a_replaced_session_does_not_tear_down_the_new_one` |
| 3 | **"假 Paired"**：对未配对隧道点"禁用→启用"会把行写成 `active`，徽标读 `status` 显示绿色 Paired，而真正的凭据字段 `paired` 前端从未使用 | `pingwaf-server/src/api/tunnels.rs`、`web/src/pages/tunnels/TunnelsTab.tsx` | 后端启用时按"凭据是否存在"决定 `active/pending`；前端新增 `stateOf()` 以 `paired` 为准 | e2e 断言 `Pending pairing`；三态语义写入 `docs/api.md` |
| 4 | **CI rustls 分支必红**：`tests/data_path.rs` 无条件引用 `connector` feature，`--no-default-features --all-targets` 编译失败 | `pingwaf-tunnel/Cargo.toml` | `[[test]] required-features = ["connector"]` | `cargo check -p pingwaf-tunnel --no-default-features --all-targets` → 0 error |

### 2.2 高危（安全 / 正确性）

| # | 问题 | 修复 |
| --- | --- | --- |
| 5 | **连接器本地 `allowed_targets` 被 CP 的 Config 推送绕过**（hello 与 PolicyUpdate 都过滤，唯独 Config 直接覆盖） | 抽出 `policy_targets()`，三条策略路径共用；空列表也作为权威值（解绑最后一个池后不再拨旧目标） |
| 6 | **吊销/轮换不踢在线会话**：摘要变了但边缘不关会话，控制台显示 online 而数据面已被拒 | `apply_policies` 在摘要变化时关闭在线会话；`pair_tunnel` 同时向在线连接器推 `Revoked` |
| 7 | **指纹轮换不推送**：边缘重装/清缓存后新指纹只落库，连接器永久 pin 失败 | 心跳里比较旧指纹，变化即 `notify_all_tunnel_connectors` |
| 8 | **离线边缘仍被当作 ingress**：`mark_offline` 只清会话不清 `agents.tunnel_*`，连接器拿到不可达的旧指纹 | 下线时清空 `tunnel_listener_addr`/`tunnel_cert_sha256`（保留运维填写的 ingress 地址） |
| 9 | **路由回退到其他源站**：隧道池无会话被跳过 → 指向它的 route 静默回退到站点默认池，把 Host/Cookie/Authorization 发给另一个源站 | 隧道池缺失时 route 保持指向该池（503），不再回退 |
| 10 | **隧道目标与池地址两套规则**：池允许裸主机名（`app.internal`），隧道目标要求 `host:port` → 目标被丢弃、边缘查不到 bridge | 新增 `normalize_pool_target(addr, tls)`（裸主机按 tls 补 80/443），CP 与边缘共用 |
| 11 | **跨租户越权绑定**：非管理员知道隧道 UUID 即可把自己的源站池代理进他人内网 | 绑定隧道要求管理员（`resolve_pool_tunnel`），并新增 `/tunnels` 读可见性（非管理员仅见自己站点绑定的隧道） |
| 12 | **删除隧道静默把内网地址变直连** | `DELETE /tunnels/{id}` 默认 409（列出引用数），需 `?force=true` 显式确认；控制台确认文案改为准确后果 |
| 13 | **配对令牌进 argv** | 连接器与安装器新增 `--token-file`；文档说明 `ps` 暴露面 |
| 14 | **会话无活性判定**（NAT 静默丢包 → 永久 online + 每请求白等 15s） | 两端控制流加 3×heartbeat 静默超时；CP 侧 `TunnelControl` 同样加读超时 |
| 15 | **yamux 流上限 512 < 策略上限 4096**：第 513 条流返回 `TooManyStreams` 会终止**整条会话** | 两端 yamux 上限提到 4096；单流失败只失败该流（`StreamLimit`），不再拆会话 |
| 16 | **终止帧可能丢失**：`close()` 先入队再翻 watch，control loop 随机选中 shutdown 分支 | shutdown 分支先 drain 已入队帧再退出（`Revoked/Drain` 可送达） |
| 17 | **DoS 面**：握手无全局并发上限 | 全局信号量 128；握手失败日志提到 `warn`（默认级别可见） |
| 18 | **拒绝响应泄露隧道存在性** | 未知/禁用/凭据错统一为 `Unauthenticated` + 同一文案，未知隧道也做等量摘要计算 |

### 2.3 部署闭环与可观测性

| # | 问题 | 修复 |
| --- | --- | --- |
| 19 | 安装器打印 "✓ Paired / Service running" 却不检查 ingress，配对成功但连接器无入口 | 配对后检查 `[[ingress]]`，为空时打印具体下一步（开 `tunnel_addr`、填 ingress、重启服务） |
| 20 | 重跑安装器用 `enable --now`，已运行单元不重启 → 新凭据不生效 | 改为 `systemctl enable` + `systemctl restart` |
| 21 | 冒烟脚本从未设置边缘 ingress → 必然失败（说明该链路未被完整走通） | 脚本先等待边缘上报指纹，再 `PATCH /agents/{id}` 填 ingress，然后配对 |
| 22 | 控制面不可达时默认日志级别无输出（最主要失败模式） | `control_plane_loop` 失败改 `warn`（退避上限 60s，最多每分钟一行） |
| 23 | `status` 子命令会开第二条 `TunnelControl` 流顶掉正在服务的连接器 | 改为读取 `run` 发布的本地 `status.json`（连接端点、生效目标、吊销原因），不再探测控制面 |
| 24 | 边缘启动失败不可见 | 监听器绑定失败 `error`；bridge 绑定失败 `warn`（仍为已知限制，见 §4） |

### 2.4 使用视角

| # | 问题 | 修复 |
| --- | --- | --- |
| 25 | 首次旅程缺"还差两步"的表达 | 配对弹窗增加自签 CA 提示；详情页无会话/无目标时给出可执行下一步（开监听、填 ingress、去绑池） |
| 26 | "重新配对"无二次确认（吊销有） | 新增 `ConfirmDialog`，说明会断开连接器、站点 503 |
| 27 | 详情弹窗是快照，30s 轮询对它无效 | 详情改为按 id 从最新列表派生 |
| 28 | Tunnels 是"刷新就丢"的 tab | tab 状态写入 URL（`?tab=tunnels`），页头按 tab 切换标题/描述 |
| 29 | 源站池选择器是裸下拉 | 选项标注 `(offline)`；无隧道时给出创建入口提示 |
| 30 | 全局开关不可见；图标按钮无 `aria-label`；`common.rename` 缺键 | 顶部禁用横幅；补 `aria-label`；三语补齐 `rename` 等键 |
| 31 | 文档缺"验证通了"步骤；控制台命令与文档不一致（无 `--server-ca-cert`） | 文档补验收命令；弹窗/文档说明自签 CA 需追加参数；`status` 语义更新 |

### 2.5 文档纠错（重要）

原文档声称"凭据明文既不进数据面也不进数据库"、`models/tunnels.rs` 声称"被攻陷边缘学不到可重放的东西"——**这两句不成立**：边缘必须在握手时看到明文才能校验摘要。已改为准确表述，并在 `SECURITY.md` / 用户指南（中英）记录：

- 边缘主机属于信任边界：被攻陷边缘可截获凭据并冒充该连接器连到其他边缘；
- 一个隧道 = 一个信任域：任何服务该隧道的边缘都能请求该隧道的任意目标；
- 吊销在边缘可连通控制面时收敛（分区边缘沿用最后一次策略，与部署的 fail-open 一致）。

## 3. 复验证据（本轮结束状态）

```
cargo fmt --all -- --check                      → clean
typos                                           → clean
cargo clippy --features=full --all-targets --all -- --deny=warnings → 0 error
cargo clippy --bin pingwaf-agent --features=full,edge -- --deny=warnings → 0 error
cargo check -p pingwaf-tunnel --no-default-features --all-targets → 0 error（CI rustls 腿）
cargo test -p pingwaf-tunnel                    → 31 lib + 2 + 2 integration 全绿
cargo test -p pingwaf-server --lib              → 706 passed
cargo test -p pingwaf-agent --lib               → 113 passed
cargo test --features=full --bin pingwaf        → 123 passed
web: tsc -b / eslint / vitest / vite build      → 0 error, 400 tests
scripts/check-docs-prompts.sh                   → 0 error
site: npm run verify                            → 2913 links OK
bash -n install.sh / scripts/tunnel-smoke.sh    → ok
```

新增回归测试：注册路径携带隧道策略、重连不拆桥、凭据轮换关闭在线会话、隧道池不回退默认池、裸主机名目标补默认端口。

## 4. 已知限制与后续计划（未在本轮实施）

| 优先级 | 项 | 说明与建议 |
| --- | --- | --- |
| ~~高（设计）~~ | ~~**边缘可见凭据明文**~~ | **已修复（第二轮）**：改为 Ed25519 短期会话令牌，见 §6 |
| 中 | 分区边缘沿用旧策略 | 与部署 fail-open 语义一致，已在 SECURITY/用户指南写明；若要更严，可加"策略最大陈旧时间" |
| 中 | 每边缘 bundle 携带全部 tunnel | 与 `site_policies` 等全局数据同构；多租户强隔离建议按部署拆分 |
| 中 | bridge 绑定失败仍只是 `warn`，控制台无法区分"未配置监听"与"绑定失败" | 建议给 `TunnelListenerStatus` 加 `last_error` 字段 |
| 中 | `pair_tunnel` 非事务（凭据已提交后推送失败） | 推送失败应可重试/幂等；当前靠下一次 bundle 自愈 |
| 低 | 回环桥零认证（本地进程可达） | 已在文档写明；边缘主机可信 |
| 低 | `tunnel_sessions` 无外键、每心跳 delete+insert | 单 agent 串行心跳下无冲突；量大时可改 upsert |
| 低 | e2e 与冒烟脚本未在本机对真实环境执行 | 需要 `E2E_*` 环境与 PostgreSQL；脚本已按真实 API 形状修正 |

## 5. 结论

- **功能可交付**：三个 P0 已修并有回归测试，CI 红灯已清，全部门禁通过。
- **安全模型已如实记录**：不再有与实现不符的宣称；剩余设计层风险有明确迁移路径。
- **使用视角**：首次旅程的断点已补上可执行引导，破坏性操作有确认与影响面说明，状态不再说假话。
- 建议下一步：实施短期签名会话令牌（关闭唯一的高危设计项），并把 `scripts/tunnel-smoke.sh` 纳入 CI 的手工触发表单。
## 6. 第二轮：高危设计项已关闭（签名会话令牌）

**变更**：边缘不再接收连接器凭据（或其摘要）。控制面用 Ed25519 签发短期会话令牌，
连接器向边缘出示，边缘用规则包中的**公钥**校验签名 + 隧道 id + 有效期。

| 环节 | 实现 |
| --- | --- |
| 密钥 | 由 `jwt_secret` 经 `SHA-256("pingwaf-tunnel-session-token-v1" ‖ secret)` 派生 Ed25519 种子；不新增需备份的密钥，随 JWT secret 轮换 |
| 令牌 | `v1.<hex(tunnel_id\|iat\|exp)>.<hex(sig)>`，两端共用 `pingwaf-tunnel/src/token.rs` 的解析/校验，签名在 `pingwaf-server/src/tunnel_token.rs` |
| 下发 | `PairTunnelResponse.session_token`（配对即得）+ `TunnelConnectorConfig.session_token`（每次配置推送与 TTL/3 定时刷新）；连接器落盘到 `tunnel.toml`，重启后 TTL 内仍可用 |
| 校验 | 边缘 `TunnelPolicy::accepts()` 验签 + 隧道绑定 + 有效期（±60s 时钟容差）；未配对/禁用/过期/错隧道/错签名一律 `Unauthenticated`，无"未配置即放行"路径 |
| 吊销 | bundle `enabled=false` 立即关会话（≤5s，连通时）；分区边缘最多到令牌过期（`session_token_ttl_seconds`，默认 3600s，可在控制台调整） |
| 凭据 | 长期 credential 仍只用于连接器 ↔ 控制面的控制流认证，边缘永远拿不到 |

**顺带修复**：
- 监听器绑定失败不再表现为"未配置"——新增 `agents.tunnel_listener_error` + 心跳 `TunnelListenerStatus.last_error` + 控制台红色提示（"已配置但未能启动：…"）。
- `pair_tunnel` 在凭据已提交后读取 ingress/targets 失败不再让 RPC 报错（避免"凭据已轮换但提示失败、令牌已失效"的陷阱）；连接器会在控制流上拿到完整策略。
- 连接器收到 `Rejected(Unauthenticated)` 时日志给出可行动提示（令牌过期/被吊销/边缘尚未收到新公钥）。

**新增测试**：`token` 模块 7 条（有效/过期/错隧道/错密钥/篡改载荷/畸形/未签名）、控制面签发与校验 2 条、边缘鉴权改用令牌后的 4 条、数据面端到端 2 条（含"签名有效但属于另一隧道必须拒绝"）。

**复验**：`cargo test -p pingwaf-tunnel` 37+2+2 全绿；`pingwaf-server` 708、`pingwaf-agent` 113、根包 123；工作区 clippy / edge clippy / rustls 腿 0 error；web 400 tests；fmt/typos/文档检查通过。

## 7. 第三轮：SOCKS5 出网 + 体验完善

### SOCKS5（不出网环境）
连接器新增 SOCKS5 出网能力，**配置文件驱动**（`tunnel.toml`），覆盖两条通道：
控制面 gRPC（tonic `connect_with_connector` + 既有 TLS）与所有边缘会话（`Connector::dial`）。

- 配置：`socks5_proxy` / `socks5_username` / `socks5_password`；命令行
  `--socks5-proxy|--socks5-username|--socks5-password` 与环境变量同名映射；
  `install.sh --mode tunnel --socks5-proxy …` 一并写入 0600 配置。
- 协议：SOCKS5 CONNECT；no-auth 与 RFC 1929 用户名/密码；**目标域名由代理解析**
  （ATYP 3，内网里通常正是本地 DNS 不可用），IPv4/IPv6（含方括号）按地址发送。
- 鲁棒性：整段握手有独立超时；每种失败都是可行动错误——拒绝所有认证方式、
  用户名/密码被拒、CONNECT 回复码（按 RFC 1928 §6 翻译）、代理提前关闭、超时、
  代理不可达；**绝不静默回退直连**。
- 测试：8 条单元测试（含进程内 mock 代理：域名/IPv4 目标、认证成功与拒绝、拒绝码、
  提前关闭、卡住超时、代理不可达）+ 1 条端到端测试（生产连接器经真实 SOCKS5 代理
  连到边缘，桥接回环收发字节）。

### 体验完善
- 详情面板新增 **使用该隧道的站点**（禁用/删除的影响面），删除确认文案带上站点数。
- 配对弹窗改为**三步清单**（执行命令 → 开启边缘监听并填 ingress → 绑定源站池），
  且该弹窗**不可用遮罩/Esc 误关**（令牌只显示一次）。
- 空列表提供 **Create tunnel** 直达按钮。
- 可访问性：可点击表格行支持键盘 Enter/Space 与可见焦点环；仅图标按钮补
  `aria-label`；新增契约测试锁定以上行为（web 测试 402 条）。
- 用户指南（中英）新增「验证是否真的通了」三步排查与 SOCKS5 章节；`docs/cli.md`、
  连接器 README、`CHANGELOG.md`、`docs/api.md`（`TunnelView.sites`）同步。

### 复验
`cargo test -p pingwaf-tunnel` 45+2+3 全绿；`pingwaf-server` 708、`pingwaf-agent` 113、
根包 123；工作区/edge clippy 与 `--no-default-features` CI 腿 0 error；fmt、typos、
`check-docs-prompts`、`bash -n` 通过；web tsc/eslint/402 tests/build 通过；站点
`npm run verify`（2913 链接）通过。
