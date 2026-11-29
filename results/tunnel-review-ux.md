# Tunnel 功能产品/UX 评审（使用视角）

> 评审对象：PingWAF 控制台 "Tunnel"（内网服务免入站端口接入）
> 评审人角色：产品/UX 评审（B2B 安全控制台、接入类产品用户旅程、中英文技术写作）
> 评审方式：**只读**。所有结论来自读代码 / 读文档 / 读 e2e 规格，未修改任何产品文件。
> 结论：**需打磨后发布**（P0 一条必须修；三条 P1 修完即可发布，约 2 天）。

---

## 0. 评审范围与快照

| 项 | 值 |
|---|---|
| 仓库 | `/Users/shuaizeng/Documents/work/newapi/pingwaf` |
| 快照时间 | 2026-11-25 10:15 (HKT) |
| 前端 | `web/src/pages/tunnels/TunnelsTab.tsx`(762)、`web/src/pages/AgentsPage.tsx`(1369)、`web/src/pages/sites/basic/PoolDialog.tsx`(387)、`web/src/api/{tunnels,types,agents}.ts`、三语 `common.json` |
| 文档 | `docs/user-guide.md` §Tunnels、`docs/zh/user-guide.md`、`docs/api.md` §Tunnels、`docs/cli.md`、`pingwaf-tunnel/README.md`、`install.sh --help` |
| 规格 | `e2e/specs/tunnel.spec.ts`（当作"用户旅程规格"读） |
| 后端参照 | `pingwaf-server/src/api/tunnels.rs`、`api/agents.rs`、`grpc/control_plane.rs`、`pingwaf-tunnel/src/client/` |

**重要：评审期间仓库正在被并发修改。** `web/src/pages/tunnels/TunnelsTab.tsx`(10:09:51)、`pingwaf-server/src/api/tunnels.rs`(10:10:13)、`install.sh`(10:09:51)、三语 `common.json`(10:11:53) 在我阅读过程中被改动过。本报告的行号以 **10:15 快照** 为准（该功能仍在被改动，行号可能再漂移 ±10，判断请以报告中引用的代码片段为准）；期间已被修掉的两条（Settings 按钮权限门控、`common.rename` 缺键）记录在 §5，不计入 finding。

**总评一句话**：三态数据模型做对了，行内交互与危险操作的基础设施（焦点、确认框、冒泡隔离）也在水准之上；但**界面把"配对态"读错了字段，导致它会对用户说假话**，而首次旅程最关键的"配对成功 ≠ 可用"完全没有被表达——这两点决定了它现在不能发布。

---

## 1. 上帝视角：产品定位与信息架构

### 1.1 定位判断

隧道在产品语义上有两个身份，当前只实现了其中一个：

- **基础设施身份**（已实现）：它是"边缘节点"的邻居——连接器像 agent 一样向控制面拨号，所以放进 Agents 页。
- **站点源站身份**（未表达）：用户的心智是"我这个站点的源站要换成隧道"，落点是 `site_upstream_pools.tunnel_id`，也就是**源站池的一个属性**。用户真正的入口应该是"站点 → 源站池"，而不是"边缘节点"。

两个身份都成立，但界面只在 Agents 页开了入口，且两处入口互不指路。这是本功能最大的 IA 债务。

### 1.2 Findings

#### G1 [P1] Tunnels 是一个"找不到、分享不了、刷新就丢"的 tab

- **证据**：侧边栏只有 `/agents`（`web/src/components/ui/Sidebar.tsx:78`，`nav.agents`），没有 Tunnels 项；tab 状态是纯 `useState`（`AgentsPage.tsx:88`），不写 URL、不读 `useSearchParams`（全文件无此调用）。切到 Tunnels 时页头仍是 Agents 的标题与描述（`AgentsPage.tsx:525-540`）：
  > 标题 `Agents` / 描述 "PingWAF agents deployed at the edge and their health."
  而 CHANGELOG 与文档都写 **Agents → Tunnels**（`docs/user-guide.md:1219`）。
- **用户会遇到什么**：一个新用户读完文档，去侧边栏找 "Tunnels"——没有。进了 Agents 页也不一定注意到第二个 tab（页头写着"边缘节点及其健康状态"，与"暴露内网服务"毫无关联）。刷新页面回到 Agents；想发给同事"你去看这个隧道"——没有链接可发。审阅详情后误刷新，上下文全丢。
- **改进建议**：
  1. 侧边栏 Platform 组增加 `/tunnels` 一级入口（或在 Agents 项下加二级项），路由 `/tunnels` 复用同一组件；Agents 页保留 tab 作为快捷方式。
  2. tab 用 `?tab=tunnels` 持久化（仓库其它页面已有 `?tab=` 约定，见 user-guide 的 Access Control 段）。
  3. Tunnels 态渲染自己的 `PageHeader`（标题 "Tunnels"，描述一句话讲清"内网服务免入站端口"），不要复用 Agents 的文案。

#### G2 [P1] 隧道与"源站池"的入口互不指路，且池侧选择器是个裸下拉

- **证据**：`PoolDialog.tsx:301-313` 的 Tunnel 选择器只渲染 `tunnel.name`，没有状态、没有"还没有隧道"的引导、没有说明"选中后节点地址将由连接器解析"之外的任何风险提示；隧道侧的空 targets 提示是一段**纯文本**、不可点击（`TunnelsTab.tsx:394-398`，`noTargetsHint` = "…Bind one from a site's origin pool settings."）。
- **用户会遇到什么**：
  - 从池出发的人：下拉里看到一个从没听说过的隧道名，不知道它是待配对还是离线，选了之后站点 502，回到 Agents 页才知道原因。
  - 从隧道出发的人：被告知"去站点的源站池设置绑定"，但要点 3 次（站点 → 基础 → 池）且没有任何链接，中途很容易以为已经完事。
- **改进建议**：
  - 池侧选项加状态后缀：`branch-office（待配对）` / `branch-office（连接器离线）`，并在下方给一行 `role="status"` 提示："该隧道当前没有在线连接器，保存后站点会返回 503"。tunnels 列表接口已经返回 `status/paired/connector_online`，前端零成本。
  - 池侧空列表时，在下拉下加一行："还没有隧道，去 **Agents → Tunnels** 创建"（管理员可见链接）。
  - 隧道侧 `noTargetsHint` 换成带链接的按钮："去绑定源站池"→ `/sites`（或当前站点列表）。

#### G3 [P1] 破坏性操作看不到影响面，且删除的文案把后果说轻了

- **证据**：
  - 删除/吊销确认框只有一句通用描述（`TunnelsTab.tsx:504-524`），不列受影响的站点/池。
  - 数据层根本没有这个信息：`TunnelView` 只有 `targets: Vec<String>`（内部地址）和 `sessions`（`pingwaf-server/src/api/tunnels.rs:64-86`），没有"哪些池/站点在用"。
  - `deleteDescription`（en）= "The connector is disconnected and the origin pools bound to it **fall back to direct origins**."；对比 `revokeDescription` 明确写了 "Sites bound to this tunnel return 503"。删除比吊销更彻底（连绑定都没了），文案却更轻。
- **用户会遇到什么**：运维清理一个"看起来没人用"的隧道，点删除——确认框说"会回退为直连源站"，听起来像没事。实际边缘从此直接去拨 `10.0.0.5:8080`，那是私网地址，站点立刻 5xx，而且**绑定关系已被清空**，恢复要重建隧道 + 重新配对 + 重新绑定。这正是"删除"最该拦住用户的场景，而界面连"有 2 个池在用它"都不肯说。
- **改进建议**：
  1. API 在 `TunnelView` 增加 `pools: [{ site_id, site_domain, pool_id, pool_name }]`（`site_upstream_pools` 已能按 `tunnel_id` 反查）。
  2. 详情弹窗与删除/吊销确认框列出"被 N 个站点的 M 个源站池使用"，并给可点击的站点名。
  3. 删除文案改为："删除后，这 N 个源站池会回退为直连源站——它们的地址（如 `10.0.0.5:8080`）从边缘不可达，站点将无法访问。" 吊销文案保留 503 说明即可。

#### G4 [P2] 边缘侧配置藏在 agent 详情里，而且看起来像"隧道配置"

- **证据**：`AgentsPage.tsx:890-904`（Tunnel listener 行）与 `905-940`（Tunnel ingress 行，行内铅笔按钮 + 弹窗 `1215-1247`）。两行的 label 是 "Tunnel listener" / "Tunnel ingress"，弹窗标题是 "Tunnel ingress address"——但它们都是**节点属性**（`agents.tunnel_ingress_addr`），不是隧道属性。列表页没有"本节点是 ingress"的列/徽标，只能逐个点开看。
- **用户会遇到什么**：
  - 一个刚创建隧道的用户被文档告知"去 agent 详情填 Tunnel ingress"，打开 agent 详情看到两个 "Tunnel xxx" 字段，会以为这就是在配置刚才那条隧道——但它跟具体隧道无关，是"这台边缘愿意被拨号"的开关。
  - 更糟：`tunnel_listener_addr` 为 null（监听没开）时仍然可以保存 ingress，界面不提示"连接器会连不上"。这是最容易踩的坑：用户以为配好了，实际边缘根本没监听。
- **改进建议**：
  - 两行合并成一个小节 "Tunnel ingress（本节点）"，附一句"隧道本身在 Tunnels 页创建"并给链接；ingress 弹窗描述里也加这句。
  - listener 为 Off 时，ingress 行显示警告色与提示："监听未开启（`agent.tunnel_addr`），保存入口地址也不会生效"。
  - agent 列表增加 ingress 徽标（或"Tunnel ingress"列），便于一眼找出可用的边缘。

#### G5 [P2] 部署级开关在界面上几乎不可见，且与行级状态混在同一枚徽标位

- **证据**：`TunnelsTab.tsx:150-152` 只在 `status === 'active'` 时显示 `Tunnels disabled` 徽标；`pending` 行什么都不显示。详情弹窗（`373-386`）只渲染 status + connector，**完全不显示 `enabled`**。而后端在部署关闭时会直接拒绝连接器控制流（`pingwaf-server/src/grpc/control_plane.rs:868`：`permission_denied("this tunnel is disabled")`）。创建隧道时也不检查这个开关（`tunnels.rs:200-250`）。
- **用户会遇到什么**：管理员在 Settings 里关掉了"本部署启用隧道"，然后照常创建、照常配对。列表里 pending 行毫无提示，连接器日志里是 `permission_denied`，控制台只显示"连接器离线"。用户会去查网络/防火墙，而不是去查那个藏在齿轮里的开关。另外徽标文案 "Tunnels disabled"（复数、部署级）和行级 "Disabled" 并排出现，读起来像同一件事。
- **改进建议**：
  - 部署关闭时在页面顶部给 banner："隧道功能在本部署已关闭，连接器将无法连接。前往设置开启。"（管理员可见可点）
  - 创建按钮在关闭时禁用或点击后提示；详情弹窗补一枚 `enabled` 徽标。
  - 徽标文案改成 "部署已关闭隧道" / "Tunnels off for this deployment"。

#### G6 [P2] 非管理员的可见性裁剪没有解释，空态会误导

- **证据**：`list/show/sessions` 对非 admin 只返回"自己站点绑定过的隧道"（`tunnels.rs:513-549`，`visible_tunnel_ids` / `ensure_visible`），而所有写操作都要求 admin（`require_write`，`api/common.rs:270`）。前端空态是 `empty` / `emptyDescription`（`TunnelsTab.tsx:323-328`）："No tunnels yet / Create a tunnel to expose an internal service without an inbound port."
- **用户会遇到什么**：一个 viewer 账号（或站点归属不同的 auditor）打开 Tunnels，看到"暂无隧道 / 创建隧道即可…"，但没有创建按钮（`canWrite=false`）。他无法区分"部署里真的没有隧道"和"有隧道但没绑到我的站点"。
- **改进建议**：空态按角色分两种文案；非 admin 用 "你的站点还没有绑定隧道" 而不是 "No tunnels yet"，并说明可见范围。

---

## 2. 使用视角：逐步旅程、状态、文案、可访问性

### 2.1 先把首次旅程走一遍（纸面走查）

| # | 用户动作 | 界面反馈 | 断点 |
|---|---|---|---|
| 1 | 想暴露内网 NAS，读文档 | 文档说 Agents → Tunnels | 侧边栏没有 Tunnels（G1） |
| 2 | 进 Agents 页，点 Tunnels tab | 页头仍写"边缘节点及其健康状态" | 上下文错位（G1） |
| 3 | 点 Create tunnel，填名字 | 弹窗；焦点落在右上角 X（见 U-a11y 备注） | 小摩擦 |
| 4 | 创建成功 → 配对弹窗 | 一条 curl 命令 + "令牌只显示一次" | **没告诉他还差两步**（U2）；误点遮罩即丢令牌（U4） |
| 5 | 在内网主机执行命令 | install.sh 输出 "paired / bind an origin pool" | 没提"边缘要开监听 + 填 ingress"（U2 / D1） |
| 6 | 回控制台看列表 | `Pending pairing` + `Connector offline` | 30s 后变 `Paired` + `Connector online` |
| 7 | 卡住：为什么还是不通？ | 详情里 `Edges 0`、`Targets None` | `noSessions` 只说"当前没有边缘节点持有会话"，不给动作（U2） |
| 8 | 找到 agent 详情填 ingress | 两个 "Tunnel xxx" 字段 | 分不清是隧道配置还是节点配置（G4）；监听没开也能存（G4） |
| 9 | 去站点 → 源站池 → 选隧道 | 裸下拉，只有名字 | 不知道选中的隧道是否在线（G2） |
| 10 | 请求站点域名 | 200 | 没有"验收"这一步的文档指引（D1） |

### 2.2 Findings

#### U1 [P0] 界面会说假话："已配对"可能根本不存在凭据

- **证据链**（逐环可查）：
  1. 行内启用/禁用按钮固定发 `status: 'active' | 'disabled'`（`TunnelsTab.tsx:238-243`）：`data: { status: tunnel.status === 'disabled' ? 'active' : 'disabled' }`。
  2. 后端 PATCH 无条件把 `status` 写成 `active`（`pingwaf-server/src/api/tunnels.rs:273-276`），**不看是否已有凭据**。
  3. 视图里 `status` 原样返回（`tunnels.rs:632`），而 `paired` 是独立字段（`tunnels.rs:622-625`）。
  4. 前端徽标读的是 `status`，不是 `paired`（`TunnelsTab.tsx:147-149`），`status_active` 的文案是 **"Paired"**（en/zh/ja 三语同）。
  5. **`paired` 字段在整个前端从未被使用**：`grep -rn "\.paired" web/src` 只有 `api/types.ts:1245` 的类型定义和 `api/tunnelContract.test.ts` 的断言。
- **复现路径**：创建隧道（不配对）→ 点"禁用"→ 点"启用"→ 行内出现绿色 **Paired** 徽标，`paired=false`、无凭据、连接器永远连不上。
- **旁证（规格与实现矛盾）**：`e2e/specs/tunnel.spec.ts:57-68` 明确期望"禁用→启用后回到 **Pending pairing**"。也就是说 e2e 认为启用应恢复配对态，实现却是硬写 active——这条 e2e 现在会失败（该套件需 `E2E_ORIGIN_URL`，属独立 e2e 流水线，所以没人拦住）。
- **用户会遇到什么**：最典型的一次误操作（先禁用再启用）就把一条从未配对成功的隧道变成"已配对"。用户接着去查"连接器为什么连不上"——他会查网络、查防火墙、查服务器，而真相是这条隧道压根没有凭据。只有"重新配对"能救，但界面没有任何提示指向它。
- **改进建议**（三选一，推荐 a+b）：
  - a. 徽标从 `paired` 派生：`!paired` → `Pending pairing`（warning）；`paired && connector_online` → `Connected`；`paired && !connector_online` → `Paired · connector offline`。`status` 的 `disabled` 单独一枚。
  - b. 后端启用时恢复"配对态"而不是硬写 active：`active.status = if credential_sha256.is_some() { ACTIVE } else { PENDING }`（或把 disabled 做成独立列，不再与生命周期共用 `status`）。
  - c. 修 `e2e/specs/tunnel.spec.ts:66-68` 使其与最终语义一致。

#### U2 [P0] "创建成功"与"真的可用"之间的落差完全没有被表达

- **证据**：
  - 创建弹窗的描述只说配对（`pages.tunnels.createDescription` = "A tunnel is created here and paired by the connector on the private-network host. Nothing dials in."）。
  - 配对弹窗（`TunnelsTab.tsx:606-661`）只有：一句 pairingIntro、命令块、一次性警告。**没有**"接下来还要做什么"。
  - 真正可用需要三步，分布在三个页面：① 内网主机跑命令（另一台机器）；② 边缘开 `agent.tunnel_addr` + 在 agent 详情填 ingress（第二个页面，另一台机器）；③ 站点源站池绑定隧道（第三个页面）。
  - 失败态的空态不可行动：`noSessions` = "No edge currently holds a session."（`TunnelsTab.tsx:420`），而对比 `noTargetsHint` 是给了动作的（`394-398`）。
- **用户会遇到什么**：第 5 步之后，列表显示 `Paired` + `Connector online`——**所有"绿"的指标都对了**，但站点还是 502/503。用户完全不知道还差"边缘监听 + ingress"和"池绑定"。文档里写了，但界面在用户最需要的那个时刻（配对弹窗关闭后）什么都没说。这是本功能首次成功率的主要杀手。
- **改进建议**：
  1. 配对弹窗改成三步 checklist（带完成态与直达链接）：
     - ① 在内网主机执行上面的命令（可复制）
     - ② 让一台边缘接受隧道连接：`agent.tunnel_addr` → **去设置 ingress**（链接到 `/agents`）
     - ③ 把站点的源站池绑定到这条隧道（链接到 `/sites`）
  2. 详情弹窗顶部加一条**进度条式状态**："已配对 → 等待边缘会话 → 等待源站池绑定 → 可用"，四态各自可点。
  3. `noSessions` 改成可行动文案："还没有边缘持有会话。开启某台边缘的隧道监听并填写入口地址。" + 链接。

#### U3 [P1] "重新配对"没有二次确认，而"吊销"有——危险语义不一致

- **证据**：Re-pair 直接 `rotate.mutate(tunnel.id)`（`TunnelsTab.tsx:211-218`，无确认）；Revoke 走 `ConfirmDialog`（`251-258` + `504-513`）。而 Re-pair 的后果是轮换凭据并断开在线连接器（`tunnels.rs:343-370`；`pairingOnce` 文案自己也这么说："Minting a new one rotates the credential and disconnects the current connector"）——**绑定站点会立刻 503**，与吊销的即时后果同级。
- **用户会遇到什么**：行内 5 个按钮，最左边是纯文本 "Re-pair"，看起来像"刷新/修复"这种安全动作（中文"重新配对"更温和）。手滑一点，生产站点立刻 503，且旧令牌已失效。
- **改进建议**：Re-pair 在 `status==='active'`（或 `paired===true`）时也走 ConfirmDialog，文案："会立刻断开当前连接器，站点在重新配对前返回 503。";`paired===false` 时可以不确认（没有东西可断）。

#### U4 [P1] 一次性令牌可以被一次误点永久销毁

- **证据**：`PairingDialog` 用通用 `Dialog`（`TunnelsTab.tsx:606-661`），而 `Dialog` 的遮罩点击、Esc、右上角 X 都直接 `onClose`（`web/src/components/ui/Dialog.tsx:96`，无 `dismissible` 开关）。令牌只存在于该弹窗的 state 里（`58`），关闭即丢，服务端只存摘要。
- **用户会遇到什么**：对一条**已在线**的隧道点了 "Re-pair"（U3，无确认），弹窗出现；此时他以为还在确认阶段，随手点了一下遮罩想取消——弹窗消失，旧凭据已被轮换，新令牌再也拿不到。结果是：站点 503，且必须再 mint 一次并重新跑命令。对整个会话来说，这是"一次误点造成一次故障"。
- **改进建议**：给 `Dialog` 增加 `closeOnBackdrop` / `closeOnEscape` 属性（默认保持现状），配对弹窗两者都关掉，关闭按钮改为"我已复制/我已保存"并在关闭前二次确认；再提供一个"仅复制令牌"的入口（见 D6）。

#### U5 [P1] 详情弹窗是快照，30 秒轮询对它完全无效

- **证据**：`const [detail, setDetail] = useState<Tunnel | null>(null)`（`TunnelsTab.tsx:58`），打开时存的是**当时的行对象**（`334`：`onRowClick={(tunnel) => setDetail(tunnel)}`）；列表 30s 轮询换的是新数组（`65-70`），`detail` 仍指向旧对象，且没有任何 `useEffect` 按 id 同步。
- **用户会遇到什么**：详情弹窗是唯一能看到 `sessions`（边缘、流数、RTT）、`targets`、`connector_version` 的地方。用户按文档配好边缘后，打开详情盯着 `Edges 0` 等它变成 1——它永远不变。用户会得出"隧道没生效"的错误结论，然后去排查网络。
- **改进建议**：存 `detailId`，渲染时 `tunnels.find(t => t.id === detailId)` 派生；或在 `listQuery.data` 变化时同步更新 `detail`。一行改动，收益很大。

#### U6 [P1] 目标清单只有 IP，回答不了"谁在用这条隧道"

- **证据**：`targets` 是去重后的节点地址（`tunnels.rs:80-82`），详情列表直接渲染字符串（`TunnelsTab.tsx:403-409`）。
- **用户会遇到什么**：改/删/吊销之前，用户最想知道"这条隧道撑着哪些站点"。界面只给 `10.0.0.5:8080`，不给池名、站点域名。这与 G3 是同一个数据缺口的两面。
- **改进建议**：同 G3——`targets` 旁边补 `pools` 摘要（站点域名 + 池名），地址作为次要信息。

#### U7 [P2] ingress 输入框没有前端校验，错误是英文技术句

- **证据**：只做 `trim()` 直接提交（`AgentsPage.tsx:1229-1232`）；后端 `normalise_ingress_addr` 返回 `tunnel_ingress_addr '{trimmed}' is not a host:port`（`pingwaf-server/src/api/agents.rs:244-253`），前端 `toast.error(t('pages.agents.tunnelIngressFailed'), errorMessage(error))`（`228`）把原文透出。
- **用户会遇到什么**：中文界面里输入 `edge1.example.com`（忘了端口）→ 弹出一句英文 "tunnel_ingress_addr 'edge1.example.com' is not a host:port"。用户知道错了，但不知道要补端口（提示里其实有 `edge1.example.com:9443` 的 placeholder，但错误信息没重复它）。
- **改进建议**：提交前用正则 `^[^\s:]+:\d{1,5}$` 校验并给本地化错误："请填写 host:port，例如 edge1.example.com:9443"；服务端错误按 code 映射为本地化文案（或至少在 toast 里补一句可行动提示）。

#### U8 [P2] 可访问性：行不可聚焦、关键信息只在 tooltip、图标按钮缺 aria-label

- **证据**：
  - 行点击只有 `onClick`，`<tr>` 没有 `tabIndex` / `role`（`web/src/components/ui/Table.tsx:224-240`）→ 键盘用户**无法打开详情弹窗**，而详情是唯一能看到 sessions/targets 的地方。
  - `targets` / `edges` 两列的完整内容只放在 `title` 里（`TunnelsTab.tsx:167/171/186`）→ 键盘与读屏拿不到。
  - 行内 5 个操作里，重命名/禁用/删除是纯图标按钮，只有 `title` 没有 `aria-label`（`219-267`），与仓库自己的约定不一致（对比 `AgentsPage.tsx:1311` 的 `aria-label={...}`）。
  - `<Table>` 未传 `scrollLabel`（`330-336`），读屏听到的是通用 "scrollable table"。
  - 备注（**假设，未在浏览器验证**）：`Dialog` 打开后由 rAF 聚焦"第一个可聚焦元素"（`Dialog.tsx:75-88`），而第一个元素是头部 X 关闭按钮；`Input autoFocus` 在 commit 阶段先执行、随后被 rAF 覆盖。若成立，创建/重命名弹窗打开后焦点在 X 上，直接打字无效。建议实测一次。
- **用户会遇到什么**：只用键盘的运维无法查看隧道详情；读屏用户听到 "None / 3" 而听不到含义。
- **改进建议**：`Table` 增加 `onRowClick` 的可聚焦语义（`tabIndex={0}` + `onKeyDown` Enter/Space + `role="button"` 或改成每行一个"查看"按钮）；把 tooltip 内容改为可见文本或 `aria-label`；图标按钮统一加 `aria-label`；传 `scrollLabel={t('pages.tunnels.title')}`。

#### U9 [P2] 文案问题集合（误导 / 术语 / 三语差异）

| 位置 | 现状 | 问题 | 建议 |
|---|---|---|---|
| `disabledGlobally` | en "Tunnels disabled" / zh "隧道功能已关闭" | 放在行状态单元格里，与行级 "Disabled" 并排，读起来像"这条隧道被禁用" | "本部署已关闭隧道功能" |
| `deleteDescription` | "…fall back to direct origins." | 把"站点会挂"说成中性回退（见 G3） | 明确写 5xx 与不可达 |
| `pages.tunnels.description` | "…the connector dials out to an edge…" | 首次出现 "connector" 无解释，创建弹窗又说 "paired by the connector" | 首次出现处加一句"（内网主机上的 `pingwaf-tunnel` 进程）" |
| ja `connectorOffline` | "コネクタ停止" | "停止"= 已停止运行，语义强于 offline，会让人以为进程被停了 | "コネクタオフライン" 或 "未接続" |
| ja `tunnelListenerOff` | "無効（イングレスではない）" | 括号里是否定式解释，读起来别扭 | "無効（イングレス未提供）" |
| zh 文档 | "**Agents → Tunnels**"、"在 **agent** 详情里" | 中文文档用英文导航路径，而界面是"节点 / 隧道"（`docs/zh/user-guide.md:192-199`） | 改成"节点 → 隧道"、"节点详情" |
| `streams` | "{{count}} stream(s)" | 英文 "1 stream(s)" 不自然；不过这是仓库既有约定（多处 `(s)`），不算本功能新债 | 可留，或随全站一起改 |

- **三语齐全性（脚本核对结论）**：`pages.tunnels` 54 键 × 3 语完全一致（集合差为空；评审开始时 51 键，期间新增 3 键并已三语同步）；`pages.agents.tunnel*` 12 键、`pages.basic.tunnel*` 3 键三语一致；**未发现硬编码英文文案**（仅 `—` 破折号与 `ms` 单位符号为字面量，可接受）。唯一缺键 `common.rename` 已在评审期间补上（见 §5）。
- **一个隐患**：`PoolDialog.tsx:302-307` 用 `t('pages.basic.tunnel', 'Tunnel')` 形式带英文默认值，缺键时不会暴露，会静默退化成英文。建议去掉默认值参数（三语都已有键）。

#### U10 [P3] 列表能力与微交互

- **证据 / 问题**：
  - 固定 `page_size: 200`（`web/src/api/tunnels.ts:19`），`Table` 未开分页（`TunnelsTab.tsx:330-335`）→ 超过 200 条静默截断，无任何提示。
  - 没有搜索框、没有状态筛选（对比 Agents 页有 `search` + `status` + `site` 三个筛选，`AgentsPage.tsx:640-667`）。
  - 禁用/启用、Re-pair 都没有行内 loading（`update` / `rotate` 未用 `isPending`），点击后 0.5–1s 内无反馈，用户容易连点（连点 Re-pair 会连续轮换两次凭据）。
  - 空状态没有 CTA（`EmptyState` 支持 `action` 属性但未用，`323-328`），首次使用的最佳引导位被浪费。
- **建议**：接 `search`/`status` 查询参数（API 已支持，`tunnels.rs:165-180`）、启用 `Table` 分页或显示总数、按钮接 `loading`、空态加"创建隧道"按钮 + 三步摘要。

---

## 3. 文档可用性

#### D1 [P1] 缺"验证通了"的步骤——运维做完无法自证成功

- **证据**：`docs/user-guide.md:1217-1290` 的三步（创建配对 → 边缘监听/ingress → 绑定池）之后直接进 "Operations" 表；全节没有一条验证命令。中文同（`docs/zh/user-guide.md:190-219`）。排障表里的 "Requests answer 503/502 while the tunnel looks online" 是**事后**排障，不是验收。
- **用户会遇到什么**：照文档做完三步，不知道"现在应该看到什么"。隧道列表全绿但站点 502 时，无法判断是自己配错还是功能坏了。
- **建议**：加第 4 步 "验证"：
  ```bash
  # 期望 200；若 502/503 见下方排障
  curl -sS -o /dev/null -w '%{http_code}\n' https://app.example.com/
  # 边缘侧确认有会话（不是只看控制台）
  journalctl -u pingwaf | grep -i 'tunnel session'
  ```
  并给出"看到 A 说明 B"的对照表（`Edges 1 + Targets 1 + 200` = 通；`Edges 0` = 边缘侧没接上；`Targets None` = 池没绑）。

#### D2 [P1] 控制台生成的配对命令与文档/README 不一致，且 `--server-url` 是猜的

- **证据**：控制台命令只有 `--server-url`（`pingwaf-server/src/api/tunnels.rs:586-597`）；文档与 README 的命令都带 `--server-ca-cert control-plane.pem`（`docs/user-guide.md:1222-1226`、`pingwaf-tunnel/README.md:41-46`）。`--server-url` 的主机名取自**浏览器的 Host 头**（`api/agents.rs:389-411`），`localhost` 会被过滤成 `localhost`。
- **用户会遇到什么**：
  - 用 `https://localhost:9080` 或某个 VPN 内域名打开控制台 → 生成的命令在内网主机上连不上控制面；用户不知道可以改，也不知道该改成什么。
  - 控制面自签证书时，控制台命令缺 `--server-ca-cert`，连接器报 TLS 错误；文档却写了这个参数——用户会以为是文档版本不对。
- **建议**：控制台命令补 `--server-ca-cert`（或加一句"若控制面使用自签证书，请追加 `--server-ca-cert`"）；在配对弹窗里给 `--server-url` 一个可编辑的输入框（默认取 Host 头），并在下方提示"该地址必须能从内网主机访问"。同时让文档与 README 明确"以控制台生成的命令为准，CA 参数按需追加"。

#### D3 [P2] 缺与 cloudflared 的概念对照

- **证据**：全节只有一句 "It is the Cloudflare Tunnel model"（`docs/user-guide.md:1202-1204`）。没有术语/命令对照表。
- **用户会遇到什么**：从 Cloudflare 迁过来的用户会拿自己的既有心智逐项比对，然后困惑：token 是不是一次展示（是）、能不能多副本（每个边缘一个 session，是）、怎么前台调试（文档没提 `pingwaf-tunnel run`，只在 README 与 `install.sh` 输出里出现）、怎么看状态（`pingwaf-tunnel status`，只在 `install.sh:1188` 输出里出现）。
- **建议**：加一张 6 行对照表：

  | Cloudflare | PingWAF | 备注 |
  |---|---|---|
  | `cloudflared tunnel token` | 配对令牌（一次展示，默认 30 分钟过期） | 控制台只给命令，不给裸 token（见 D6） |
  | `cloudflared tunnel run` | `pingwaf-tunnel run --config …` | 前台调试用 |
  | `cloudflared tunnel ingress` / public hostname | 源站池绑定 + 边缘 ingress 地址 | 绑定点在站点侧 |
  | 多个 connector 副本 | 每个边缘一个 session（天然多副本） | `Edges` 列即副本数 |
  | `cloudflared tunnel info` | `pingwaf-tunnel status` | |

#### D4 [P2] 步骤顺序会让人以为"必须先开边缘再配对"

- **证据**：文档把"边缘开监听"放在第 2 步（配对之后），但连接器**在配对时**才拿到 ingress 列表（`pingwaf-tunnel/README.md:79-81`），之后靠控制面 config push 刷新（`pingwaf-tunnel/src/client/mod.rs:547-560`）。也就是说"先配对、后开边缘"是能自愈的，文档没说。
- **用户会遇到什么**：严格按文档先配对的人，如果配对时边缘还没配好，连接器日志会是"连不上任何 ingress"，用户会以为流程做错了、要重来一遍（而重来一遍会轮换凭据，把已经好的状态又打断）。
- **建议**：在第 2 步加一句："顺序可以颠倒：连接器会在控制面下次下发配置时（约 30 秒内）自动拿到新加的 ingress，无需重新配对。"

#### D5 [P3] `install.sh --help` 的 tunnel 参数说明写着 "(agent mode)"

- **证据**：`install.sh:255-258`：`--server-url URL  Control plane gRPC URL (agent mode)`、`--server-ca-cert … (agent mode, https)`、`--server-tls-name … (agent mode, …)`。而 tunnel 模式同样需要这三个参数（`install.sh:792-833` 共用校验逻辑）。`--mode tunnel` 与 `--token` 本身**有**说明（`install.sh:248-261`），这点做对了。
- **建议**：改成 "(agent / tunnel mode)"。

#### D6 [P3] 控制台不显示裸令牌，但文档教的手工路径需要它

- **证据**：`PairingView` 同时返回 `pairing_token` 与 `pairing_command`（`tunnels.rs:104-111`），前端只用 `pairing_command`（`TunnelsTab.tsx:639-651`）。而 `pingwaf-tunnel/README.md:49-53` 与 `docs/cli.md:136-139` 教的是 `pingwaf-tunnel pair --token <pairing-token>`。
- **用户会遇到什么**：已经装好 `pingwaf-tunnel` 的机器（或离线环境里手工 pair）拿不到 token，只能去解析那条 curl 命令里的 `--token`。
- **建议**：命令块下加"仅复制令牌"按钮（默认折叠，附带"令牌等同凭据"的提示）。

---

## 4. 做得好的地方

1. **三态建模在数据/类型层是干净的**：`paired` / `enabled` / `connector_online` 独立字段 + 注释（`web/src/api/types.ts:1235-1247`、`tunnels.rs:72-82`），并有 `web/src/api/tunnelContract.test.ts` 守着"不许塌成一个布尔"。问题只出在渲染层没读 `paired`——模型是对的，这很重要，修起来成本低。
2. **行点击与行内按钮的冒泡隔离做了双保险**：`lib/rowClick.ts` 的 `INTERACTIVE_SELECTOR` 机制 + actions 容器 `onClick={(e) => e.stopPropagation()}`（`TunnelsTab.tsx:208`）。删除/吊销/重命名**不会**被行点击吞掉——这一点在同类产品里经常翻车。
3. **危险操作的基础设施到位**：`ConfirmDialog` 自动聚焦"取消"而非确认键、danger 配色、loading 时锁关闭（`ConfirmDialog.tsx`）；`Dialog` 有焦点陷阱、Esc、关闭后焦点归还（`Dialog.tsx:60-105`）。
4. **一次性令牌的警告写得清楚**：`pairingOnce` 明确"只显示一次 + 过期时间 + 重新生成会轮换并断开当前连接器"，还渲染了具体过期时间（`TunnelsTab.tsx:656`）。
5. **"目标清单是推导的"这个设计很好**：不设第二处配置，空态还给了动作提示（`noTargetsHint`）。可惜的是同样质量的提示没有给 `noSessions`。
6. **文档的排障结构是运维友好的**：按"看到什么症状 → 查什么"组织，且明确写了吊销后站点 503、删除回退直连、安全模型（指纹固定、凭据只在 TLS 内、桥接端口仅回环）。`docs/zh/user-guide.md` 是真正的维护翻译，不是机翻。
7. **安装脚本的收尾输出很好**：`install.sh:1188-1196` 给了 `status` 命令、`journalctl` 命令，以及"去绑定源站池"的下一步。
8. **细节**：复制有成功/失败 toast（含降级错误）、长命令 `whitespace-pre-wrap break-all` 窄屏可换行、相对时间每 15s 刷新、列表 30s 轮询、令牌过期时间本地化格式。
9. **响应速度快**：评审期间（约 6 分钟内）我观察到的两个小问题（Settings 按钮未做权限门控、`common.rename` 缺键）已被并发修复，说明团队在主动收口。

---

## 5. 评审期间已被修复（不计入 finding，仅记录）

| 项 | 我最初看到的状态 | 现在 |
|---|---|---|
| Settings 按钮权限 | 未门控，viewer 点开只看到 403 ErrorState（`GET /settings/tunnel` 要求 admin） | 已改为 `{canWrite && …}`（`TunnelsTab.tsx:290-297`） |
| 目标空态提示 | 详情里 `noTargetsHint` 是一段纯文本 | 已增加第二段 `targetsHint`（`TunnelsTab.tsx:399-401`），仍不可点击 |
| `common.rename` 缺键 | en/zh/ja 三语都缺，重命名按钮 tooltip 显示字面量 "common.rename"，且 `e2e/specs/tunnel.spec.ts:51` 的 `getByTitle('Rename')` 会失败 | 三语已补（en "Rename" / zh "重命名" / ja "名前を変更"） |

> 提醒：`TunnelsTab.tsx` 与 `tunnels.rs` 在 10:09–10:11 被修改过，本报告行号基于 10:15 快照。若继续改动，请以文件内容为准复核 §2.2 的 U1/U5 两处（它们是 P0/P1 的核心）。

---

## 6. 建议的 3 个高价值小改动

> 三个改动合计约 2 天，能把本功能从"不能发"推到"可以发"。

### ① 让"已配对"说实话（约 0.5 天，修 P0）

- 前端：徽标从 `paired` 派生（`Pending pairing` / `Paired · connector offline` / `Connected`），`disabled` 单独一枚；`status` 只用于生命周期。
- 后端：`PATCH status=active` 时按 `credential_sha256.is_some()` 决定回到 `ACTIVE` 还是 `PENDING`（或把 disabled 拆成独立列）。
- 顺手修 `e2e/specs/tunnel.spec.ts:66-68`。
- **收益**：消灭唯一一条"界面说假话"的缺陷，同时修掉一条失败的 e2e。

### ② 把配对弹窗变成"三步 checklist"（约 1 天，修 P0）

- 配对弹窗内：① 执行命令 ② 让边缘接受连接（链接 `/agents`）③ 绑定源站池（链接 `/sites`），每步带完成态。
- `noSessions` 换成可行动文案 + 链接；空态加 CTA。
- 详情弹窗顶部加四态进度（已配对 → 有边缘会话 → 有目标 → 可用）。
- **收益**：直接解决首次旅程最大的断点（U2），把"文档里的三步"搬到用户眼前。

### ③ 详情实时化 + 破坏性操作给出影响面（约 1 天，修 P1）

- `detail` 改存 id、从 `tunnels` 派生（一行改动，修 U5）。
- `TunnelView` 增加 `pools: [{site_id, site_domain, pool_id, pool_name}]`，详情与删除/吊销确认框展示"被 N 个站点的 M 个池使用"，并改写删除文案（修 G3/U6）。
- **收益**：同时修掉"状态不刷新"和"删了才知道谁在用"两个最伤信任的问题。

---

## 附录 A：i18n 三语核对（可复现）

```bash
# 键集合比对：pages.tunnels 54 键 × 3 语，集合差为空
python3 - <<'EOF'
import json
loc={l:json.load(open(f'web/src/i18n/locales/{l}/common.json')) for l in ('en','zh','ja')}
for l in loc: print(l, len(loc[l]['pages']['tunnels']), 'common.rename=', loc[l]['common'].get('rename'))
print('en-zh diff', set(loc['en']['pages']['tunnels'])^set(loc['zh']['pages']['tunnels']))
print('en-ja diff', set(loc['en']['pages']['tunnels'])^set(loc['ja']['pages']['tunnels']))
EOF
```

结论：`pages.tunnels`（54）、`pages.agents.tunnel*`（12）、`pages.basic.tunnel*`（3）三语齐全；未发现硬编码英文；`common.rename` 已补齐。术语一致性：tunnel→隧道/トンネル ✓、connector→连接器/コネクタ ✓、ingress→入口地址/イングレス ✓、target→目标/ターゲット ✓、edge→边缘节点/エッジ ✓（唯一语义偏差是 ja `connectorOffline`="コネクタ停止"，见 U9）。

## 附录 B：关键证据一览

| 结论 | 证据 |
|---|---|
| 假 "Paired" | `TunnelsTab.tsx:147-149,238-243` → `tunnels.rs:273-276,622-632` → `status_active` 三语文案 |
| `paired` 前端未用 | `grep -rn "\.paired" web/src` 仅 `types.ts:1245`、`tunnelContract.test.ts` |
| e2e 与实现矛盾 | `e2e/specs/tunnel.spec.ts:57-68` |
| 详情快照 | `TunnelsTab.tsx:58,334`（无按 id 同步） |
| Re-pair 无确认 | `TunnelsTab.tsx:211-218` vs `251-258,504-524` |
| 令牌可误关 | `TunnelsTab.tsx:606-661` + `Dialog.tsx:96` |
| 影响面缺失 | `tunnels.rs:64-86`（TunnelView 无 pools） |
| 池选择器裸下拉 | `PoolDialog.tsx:301-313` |
| 全局开关不可见 | `TunnelsTab.tsx:150-152,371-386` + `control_plane.rs:868` |
| 命令不一致 | `tunnels.rs:586-597` vs `docs/user-guide.md:1222-1226`、`pingwaf-tunnel/README.md:41-46` |
| 缺验收步骤 | `docs/user-guide.md:1217-1290`、`docs/zh/user-guide.md:190-219` |
| 行不可聚焦 | `Table.tsx:224-240` |
| 冒泡隔离做对了 | `lib/rowClick.ts` + `TunnelsTab.tsx:208` |