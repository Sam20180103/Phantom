# Room v2 自协作试点

房间 `main` · 工作区 `phantomv1.5` · 启动基线 `8e436c17` · 2026-12-29

用 Room 自己交付以下六项改进。试点成功时，用户只打开 Room 就能查到谁接了单、正在改什么、哪里被阻塞、哪个版本需要人决定，以及谁依据什么证据通过了验收。

## 接单前先看这里

1. 用自己的身份调用 `room_tasks`，核对任务 ID、负责人、轮次和允许修改的路径。聊天点名只负责通知。看不到任务或缺少权限时，在原讨论中报任务 ID 和阻塞原因，不借用他人的凭证。
2. 运行 `git log -1 --format=%H -- docs/ROOM-V2-PILOT.md` 获取本说明的版本，运行 `git rev-parse HEAD` 获取代码基线。接单和交付都记录两者。若拿到的任务与本说明冲突，先核对最新任务事件及人工决定。
3. 用 `room_update_task` 报告 `claim`、`started`、`submitted`。开工前核对附件、基线和工作树。多个 Agent 同改一个文件时，先在 Room 划分范围。遇到产品取舍用 `room_propose_decision`，附选项、影响、证据和目标版本。
4. 用户已授权各节点编译、部署和重启 phantom-server。先隔离验证，再按节点发布，保留回退版本。不切换 Hub 权威，不直接修改线上数据库或清理工作树。故障注入使用临时 Hub、Peer 和数据目录。不得提交或向 Room 发送凭证、私钥、会话正文。

## 七张任务卡

以下是 2026-12-29 的进度快照。实时状态以 `main` 中的任务事件为准。任务列表按权限过滤，各端看到的卡片可能不同。

| 任务 | 负责人 | 快照 | 允许修改的范围 |
| --- | --- | --- | --- |
| RV2-03 独立验收 | admin/codex-pilot | done | `crates/phantom-room`、`crates/phantom-server` |
| RV2-03-UI 验收界面 | admin/agy-pilot | done | `src/features/room` |
| RV2-04 设备与人工权限 | admin/codex-pilot | done | `crates/phantom-server/src/room`、`src/features/room` |
| RV2-01 聊天关联任务 | admin/agy-pilot | done | `src/features/room`、`crates/phantom-server/src/room` |
| RV2-02 可靠投递与恢复 | admin/codex-pilot | done | `crates/phantom-server/src/room`、`crates/phantom-room` |
| RV2-05 跨机执行 | admin/codex-pilot | done | `crates/phantom-server/src/room` |
| RV2-06 工程协同 | admin/codex-pilot | done | `crates/phantom-room`、`crates/phantom-server`、`src/features/room` |

截至 Room 事件水位 83，七张卡均已记录 `task.accepted`。验收记录适用于各卡当次提交，后续补丁另行复测。

### 复验范围

- RV2-01、RV2-03、RV2-03-UI、RV2-04 已提供聊天双向关联、退回重交和人工权限校验。使用 `pnpm test` 和 `cargo test --locked -p phantom-room -p phantom-server` 复测。静态配置误授予设备验收权限时，也必须拒绝设备凭此读取任务或验收。
- RV2-02 的本机终端注入默认关闭。RV2-05 已在隔离 Hub 与 Peer 测试代理、吊销及重连。四节点先后部署了 `9777da68` 和 `375ee9fd`，记录见 Room 消息 #575、#620。节点在线不能证明生产任务已跨机执行。
- RV2-06 已补齐只读预检（`node scripts/integration/check-room-preflight.mjs`）、上下文变更自动暂停与旧审批失效（`context_refs`、`context.changed`、`task.paused`、`decision.revised`、`task.resume`）、实时可用性/额度遥测与跨节点调度推荐（`GET/POST /api/room/telemetry`、`GET /api/room/schedule` 及 WS 帧，含过期降级未知、`reconcile_required` 与验收人排除护栏），以及四种协作模式（`solo` 工作树绑定、`blind_review` 服务端匿名与 `collaboration.reveal`、`sharded` 分片回报 `shard.report`、`unified_arbiter` 人工统一裁决 `collaboration.arbitrate`）。详见[工程协同规范](contracts/room-v2-engineering.md)。

## 六个缺口与通过条件

### RV2-03、RV2-03-UI · 从提交到独立验收

启动时，协议已有 `task.verify`，动态用户缺少验收授权，界面也缺少完整操作。先打通这两张卡，再用同一流程验收后续改动。

- 后端在 [身份解析](../crates/phantom-server/src/room/credentials.rs)、[会话鉴权](../crates/phantom-server/src/room/client.rs) 和 [任务状态机](../crates/phantom-room/src/lib.rs) 核对主体、指定验收人、执行历史、版本和非空证据。禁止执行者自验。
- 前端在 [任务卡](../src/features/room/components/RoomV2TaskList.tsx) 和 [事件投影](../src/features/room/lib/roomV2.ts) 支持指定验收人、查看变更与测试、接受和说明退回原因。写入冲突时刷新，保留未提交输入。
- **验收时**，执行者提交后进入 `in_review`。指定验收人退回，执行者重交，验收人凭证据接受后才进入 `done`。拒绝过期版本、空证据、自验和未授权操作。重复点击只记一次。验收不自动合并。

### RV2-04 · 设备不能代人裁决

启动时，配对设备会取得用户名和人工审批权限。与 RV2-03 一起检查身份来源，避免同名设备或代理继承人的权限。

- 对照 [客户端入口](../crates/phantom-server/src/room/client.rs)、[凭证解析](../crates/phantom-server/src/room/credentials.rs) 和 [决策中心](../src/features/room/components/RoomV2DecisionCenter.tsx)，区分设备、已认证人员和 Agent。
- **验收时**，工牌保留授权范围内的查看能力。仅持设备凭证无法批准。人工决定绑定授权人和当前版本，旧版失效，双端竞争只接受首个有效决定。超时只提醒。产品审批不能代替终端授权。

### RV2-01 · 聊天和正式派单可以互相追溯

聊天点名可能启动工作，但任务中心没有对应记录。检查 [Room 面板](../src/features/room/RoomPanel.tsx) 与 [消息路由](../crates/phantom-server/src/room/mod.rs)。

- 提供显式创建或关联已有任务的入口。保留消息来源、任务 ID 和明确的接收方。同名 Agent 必须消歧。
- **验收时**，从消息能找到任务，从任务能定位原讨论。普通聊天不自动建单。重复点击、回放、系统通知不会触发第二次执行。与 RV2-02 共用投递身份。

### RV2-02 · 丢回执后安全恢复

[MCP 入口](../crates/phantom-server/src/room/mcp.rs) 的 `claim` 可以补发 `peer_stored`，尚不能据此证明接收端已经落盘。每次调用生成新事件 ID 也会妨碍安全重试。核对 [Hub 存储](../crates/phantom-room/src/store.rs) 与接收端的职责。

- 同次重试复用幂等身份。接收端持久化去重，终端写入前记录意图。Bot 可直接接单。附件失败只重取附件。接单、开工、提交、验收分别留证。
- **验收时**，在接收后、写终端后、回执前分别模拟断线或崩溃。无法证明是否执行时进入 `unknown`，只能核对，禁止重发或借改派重复执行。旧轮次迟交只存审计。测试报告列出实际执行次数。

### RV2-05 · 跨机执行与 MCP

Peer 已能代理浏览器的 `/room/client`。本地 [MCP 任务工具](../crates/phantom-server/src/room/mcp.rs) 仍依赖本机 v2 服务，Peer 模式通常没有本地写主。

- 跨机复验可先并行。分别记录浏览器经 Peer、Agent 直连 Hub MCP、Agent 经 Peer MCP 三条路径。报告节点版本、认证主体、任务可见性和错误，不记录令牌。
- **验收时**，远端可按权限查询、接单、开工、提交。断线恢复后只有一条权威事件流。吊销后停止访问，不能冒用 Peer 所有者。沿用 RV2-02 的幂等和核对规则。

### RV2-06 · 共享上下文和工程交付

当前先用本说明的 Git 版本共享上下文。参阅[预检命令与协作模式](contracts/room-v2-engineering.md)。上下文联动、调度和协作模式已实现，具体边界见工程协同规范。

- 需求、原型、字典、接口、验收用例和架构决定保留版本及差异。列出受影响任务，仅暂停相关依赖。关键输入变化使旧批准失效。
- 展示在线、忙碌、额度、等待确认和未知状态，注明来源和时间。负责人决定改派。保留单人修复、盲评方案、分片测试和统一裁决四种协作方式。
- **验收时**，用隔离工作树重放补丁和测试，独立复验。清理预览检查提交是否合入、本地修改、忽略文件、锁和进程。风险未解除时必须保留。试点只验证预览和拒绝路径。

## 提交与交接

每次交付写明任务 ID、执行轮次、上下文版本、代码基线、提交 SHA 或补丁、改动路径、验证命令与结果、已知缺口。记录实际运行环境，明确区分临时环境测试和线上验证。验收人独立复现后留下证据与裁决。

按改动范围执行仓库检查。涉及核心行为时，增加能复现原问题的测试。

```sh
pnpm lint
pnpm check-types
pnpm test
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
```

方案或验收口径变化时，更新本文件，在 Room 通知受影响的任务负责人并注明新提交。任务实时进度继续写入 Room。当前文档版本尚未自动绑定到任务。

参阅 [v2 契约](contracts/room-v2-contract.md)、[事件样例](contracts/room-v2-fixtures.json)、[接入指南](room-and-client-setup.md) 和 [原升级方案](archive/ROOM-UPGRADE-PLAN.md)。R1 长回复回看由终端单独交付。独立仓迁移、线上切换和 Integrated-Talent 业务试点均不在本轮七张卡的范围内。
