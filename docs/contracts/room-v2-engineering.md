# RV2-06 工程协同规范

## 当前可运行的预检

在工作树外运行 `node scripts/integration/room-preflight.mjs <工作树绝对路径> <本地目标分支> <完整基线SHA>`。先在主仓确认目标分支已同步。输出包含两端提交、相对基线变化的已登记文档和建议复审的任务。资源快照标明 node:os 来源、时间、可用并行度和空闲内存。Agent 额度和状态缺少可靠来源时显示 unknown。只计算已提交的版本差异。本地修改另列为风险。

`contextChanges` 为每份变更文档列出基线、工作树提交、目标分支提交中的 Git blob ID，缺失用 `null` 表示。任一端内容偏离基线时，`context_changed` 阻止沿用旧预检结果，`reviewTasks` 仅列出映射到这些文档的任务。预检不会向 Hub 写入决定。Git 的 `assume-unchanged` 或 `skip-worktree` 标记会触发 `incomplete_index_visibility`，即使 Git 配置隐藏未跟踪文件也会显式检查它们。

返回 0 表示人工复审，1 表示保留，2 表示证据不可用且保留。三者均无删除权限。主工作树、目标分支工作树、未合入提交、修改、忽略文件、未跟踪文件、工作树锁、Git 操作和可见进程都能阻止进入复审。进程检查仅覆盖 Linux 同用户的 cwd、可执行文件和打开的文件描述符。其他系统保留。检查存在时间窗口，不可据此自动清理。

运行 `node scripts/integration/check-room-preflight.mjs` 可在一次性仓库重放补丁，核对未合入、加锁、忽略文件及进程占用等拒绝路径。脚本只处理自身创建的测试目录。

## 已实现的工程协同能力

1. **版本化上下文与变更联动**：`task.create` 可携带 `context_refs`（`requirement`/`prototype`/`dictionary`/`contract`/`acceptance`/`decision`，记录 `repo`、`path`、`rev`）。人工提交 `context.changed` 时，Hub 在单事务内按直接引用和 `depends_on` 依赖图（防环遍历）找出受影响的活动任务，仅暂停相关分支（写入 `task.paused`，保留原业务阶段），并自动提升受影响决策的 `revision`、重置为 `pending`（写入 `decision.revised`），使旧批准失效（旧版本裁决报 `revision_conflict`）。无关任务不受影响。已批准和待审批的卡片均更新版本。Hub 拒绝 `invalidate_decisions: false`。必须先重新审批并通过 `task.resume` 才可恢复执行。恢复时 Hub 自动更新已绑定的直接引用，并通过 `task.resumed` 回传。若显式提交已有引用集合，须与更新后的集合一致。
2. **实时额度采集与跨节点调度**：`phantom-room` 持久化脱敏遥测（`availability`、`quota`、`remaining_pct`、`reset_at`、`source`、`observed_at`、`ttl_secs`），禁止原始账户与敏感字段进入 Room；Agent 仅可上报自身身份，禁止冒充；超时样本自动降级为 `unknown`。`phantom-server` 通过 `GET/POST /api/room/telemetry` 与 `GET /api/room/schedule?task_id=...`（同时提供 `room.v2` WS 帧）合并跨节点 Peer 实时状态与自报额度，按可用性、额度与当前负载排序推荐，自动排除独立验收人、已耗尽和过期节点；存在未核对投递时锁定改派（`reconcile_required`），改派由负责人显式确认执行。
3. **四种协作模式**：`task.create` 可选 `collaboration`：
   - `solo`：支持绑定唯一 `worktree_id`，`started` 校验一致。
   - `blind_review`：评审前由服务端对非创建者/非作者的评审人隐藏作者身份（替换为 `blind:<task_id>`），同组未授权成员互不可见；创建者显式提交 `collaboration.reveal` 后恢复真实作者。
   - `sharded`：声明分片集合，执行者通过 `shard.report`（含 MCP `room_update_task` 的 `shard_report`）记录每片 `input`、`command`、`exit_code`、`summary`；`submitted` 时校验所有分片已回报或在 `gaps` 中显式说明。
   - `unified_arbiter`：指定人工 `arbiter` 与全部候选版本；仅获授权的人工裁决者可提交 `collaboration.arbitrate`，必须引用全部候选并记录缺失证据，裁决不触发自动合并或绕过独立 `task.verify`。
4. **未来独立仓演进约束**：继续固定协议、样例和兼容矩阵，跨仓发布需通过内嵌和独立宿主的相同测试。保留单写主和显式迁移，断线不升主。
