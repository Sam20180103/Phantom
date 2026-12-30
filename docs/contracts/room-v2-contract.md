# Room v2 最小协议与演进清单

Phase 1 评审稿，配套 [JSON 样例](room-v2-fixtures.json) 和 [原方案](../archive/ROOM-UPGRADE-PLAN.md)。本文定义实现和验收目标。当前不迁移数据、不切换 Hub、不改变 v1。下文“首版”指 R2/R3 发布要求。R1 独立交付，R4 字段只预留，未声明能力时不得显示成功。

## 1. 部署与信任边界

- 同仓 `crates/phantom-room` 负责协议、路由、事件、持久化、授权和状态投影。零 phantom-core、rmux、Ghostty、VNC 依赖。Hub 不调用 Executor。节点负责终端、队列、工作区与附件。内嵌也使用相同的派单和回执。
- 默认 phantom-server 内嵌。R2 同时提供可选 phantom-roomd。独立模式下 node10 也作为 peer 连接。保留 /room/ws 和 /room/client。外部端直连独立服务或独立代理。节点 /room/post 保留 say、本机 agent 认证、workspace 内 handoff 校验和署名，转发已认证来源和引用。独立 Hub 不读取节点路径，不把转发者冒充成本地用户。
- 每房间配置唯一权威 Hub。启动写服务前持有本地数据目录排他锁直至退出，第二实例拒启。不同目录须靠明确配置和切换流程防双主。断联不自动升主。切换先停派、排空或记录未决、停旧写主、备份并校验、启动新主、核对游标和未决投递后恢复。回退同样先停写，禁止用旧快照覆盖新事件。
- 验收两个模式共用同一组样例。独立模式重启 node10 Phantom 时，其他 peer、工牌和 Bot 的连接与互发保持正常，仅 node10 执行能力离线。复测同目录双启、网络分区和重启恢复。

## 2. 首版协商、身份和信封

连接认证后双方交换 `{"v":2,"kind":"hello","room_id":"main","features":["task.v2","decision.v2","artifact.sha256","terminal.inject"]}`。仅在已协商支持扩展的连接发送该帧，旧连接保持 v1。按双方交集启用，决策依赖任务能力，必需附件要求校验能力。缺任务能力显示“无接单回执能力”，禁止派单和伪造回执。普通聊天沿用原点名与互相点名保护。只有显式创建才产生任务。任务卡、回执、回放和提示中的 @ 永不触发聊天注入。

认证层生成 `{principal_id,kind,scopes}`，可附 device_id、来源 peer。kind 为 human、device、agent、external_bot。稳定 ID 独立于显示名和凭证轮换。peer 只能转述绑定给它的主体，Hub 校验来源。消息正文不能指定操作者。旧 client-token 保留原聊天权限，不自动获 v2 权限。有效权限取凭证范围、房间成员权限和对象授权的交集。

| 权限 | 附加条件 |
| --- | --- |
| chat | 沿用聊天可见范围。任务、决策和证据仅向获授权参与者提供，列表和回放也过滤 |
| task:write | 可创建任务。修改、改派、取消、核对、提出或更新决策限获授权负责人或创建人 |
| task:verify | 指定独立验收人，禁止执行者自验，包括同一人换设备 |
| decision:approve | 当前已认证 human 且在 approvers 内。工牌需绑定该人及有效会话，设备凭证本身不足以批准 |

执行回执仅限绑定投递的当前接收者或其受信节点，不能借此写任意任务。节点证明收件、附件和终端写入，Agent 或 Bot 本人证明接单、开工和提交。审计保留实际来源及代理链。授权失效立即停止该主体读写。

### 线上的 JSON 对象

样例中每个 command、receipt、event 均为独立对象。ID 是不透明字符串，时间为 UTC RFC 3339，版本和轮次为正整数，创建前版本为 0。公共字段为 `v=2, room_id, task_id, kind, data`。缺必填项、未知写操作或越权请求拒绝且不产生业务事件。兼容新增可选字段，未知关键事件停止应用并重新协商。

| 对象 | 公共字段之外的必填字段 | 语义 |
| --- | --- | --- |
| command | request_id、expected_version | 客户端写请求。decision.resolve 用 data.expected_revision 代替任务版本 |
| receipt | delivery_id、attempt、recipient、event_id | 节点事实。发送方生成稳定事件 ID，重传保持原值，不携带 Hub 版本 |
| event | seq、event_id、at、actor_id、version | Hub 提交后的事实。投递相关事件另带 delivery_id、attempt、recipient。接收回执时沿用其 event_id |
| 写响应 | v、room_id、task_id、request_id 或 event_id、result | 无 kind/data 要求。成功返回 version，冲突给有权者返回当前 version 或 revision，禁止泄露未授权对象 |

样例中的 hub 是系统保留 ID。seq 是房间内持久递增游标，允许跳号，与 v1 聊天 epoch/seq 分离。version 是单任务每条已提交事件递增的版本。重连请求 `{"v":2,"kind":"sync","room_id":"main","after":42}`，先应用授权范围内的后续事件，再接实时流。游标失效返回带一致性水位的授权快照（任务、投递、待决卡、阻塞），之后仅补水位之后的事件。按 event_id 去重，展示回放绝不进入执行队列。

本地 SQLite WAL，Hub 单写。先认证授权，再按 (room_id, principal_id, request_id) 查幂等记录。同一请求语义重试返回原结果并标 replay，换内容报 idempotency_conflict。新请求再比版本，不符报 version_conflict。回执按房间、投递和 event_id 去重并核对来源、内容和轮次，禁止 ID 串用。状态、事件、待发 outbox、幂等结果同事务提交，提交后才发布。故障恢复重扫 outbox。聊天可留 JSONL，不能充当任务账本。WAL 不替代排他锁。

## 3. R2 首版任务与投递

- task.create 由客户端生成稳定 task_id。用户填 goal、assignee、scope、acceptance。系统补 workspace_id、身份和可读的 repo、baseline。forbidden、depends_on、artifacts 默认空数组。verifier 在验收前指定。任务依赖要求同房间可见、无环。无仓库任务用明确的上下文版本替代基线。
- task.create 可选 data.source_message，内容仅含 epoch 和 seq。epoch 由 1 到 64 个 ASCII 字母、数字、下划线或连字符组成，seq 为正安全整数。task.link_message 用相同字段和 expected_version 关联已有任务，产生 task.message_linked。相同请求重放返回 replay。同一任务重复关联或同一操作者向同一接收人重复关联同一消息返回 already_linked。只保存房间内指针，客户端按 epoch 和可见历史定位。Hub 不验证 v1 消息正文，指针不授予读取权限。关联不派发。
- task.created 建立 open。可执行时同事务登记 registered 和 outbox。每个 (task_id, attempt, recipient) 对应唯一 delivery_id，初始 attempt=1。task.reassign 传 assignee、reason，撤销旧派发并增轮，发 task.reassigned。旧轮次迟到只存审计，返回 audit_only。存在未知执行风险时先核对，不能靠改派绕过限制。
- task.cancel 必须传 reason，task.cancelled 终止后续派发，保留证据和已有提交。阻塞、暂停、等待决策是附加条件，保留原阶段、原因及解除条件。显示最后活动和停滞建议。已接单超时不得自动另派。

| 投递或业务事实 | 生产者及条件 | 投影 |
| --- | --- | --- |
| registered | Hub 已持久登记 | 已登记 |
| peer_stored | 接收端持久化 inbox 和投递 ID 后确认 | 已送达 |
| artifact_verified / artifact_failed | 节点对每个必需附件核验 ref、bytes、sha256，失败给 reason | 失败只重取文件，保留投递阶段 |
| injection_intent / injected | 仅终端，空闲且前置通过，先本地落盘意图，再写终端，成功后记事实 | 意图不算已输入，只有 injected 才算 |
| acked | 接收者显式确认任务、轮次、基线 | 已接单，投递成功终态。非终端可从 peer_stored 直接确认 |
| started | 接收者核对附件、依赖、基线和工具链，报告工作树或执行上下文 | in_progress |
| submitted | 交付物可读，报告 commit（如有）、changes、artifacts、checks、gaps | in_review |
| task.accepted / task.returned | task.verify 提交 verdict=accept 或 return、evidence，退回必须有 reason | done 或 in_progress。验收不授予合并权 |

ref 是节点限定的逻辑引用，禁止任意路径。摘要为原始字节 SHA-256 小写十六进制。接收端核对大小和摘要，缺件或损坏不得注入或开工。基线缺失、工具链不兼容、依赖未满足均显示具体阻塞原因。投递事实乱序时先同步缺失证据，不能推断接单或回退已确认事实。

仅确定未送达时允许有限退避重试。delivery.retry 携带 delivery_id，沿用原 ID，产生 retry_scheduled。接收端持久去重。写入与记账无法原子完成。崩溃残留意图或丢回执且无法确认执行时标 unknown，禁止自动、手动重发及重复注入，返回 reconcile_required。正常已输入待确认仍显示 injected。delivery.reconcile 仅查询节点日志和 Agent 事实，补证后恢复已证阶段。没有可靠证据则保留 unknown，人工核对留痕。明确未执行且旧派发已隔离后才允许新轮次。禁止将超时当作未执行证据。

## 4. R3 首版决策

decision.open 和 decision.revise 提交完整卡片，事件为 decision.opened 和 decision.revised。必填 decision_id、category、subject_ref、revision、background、choices、recommended、rationale、evidence、approvers、blocks、no_action，可选 deadline。每项选择有 choice_id、label、impact，首版用 approve/reject，预留多方案选择。集中展示待决、待验收、阻塞、自动运行。窄屏须能核对版本和影响，权限不足只读。

| category | 触发与证据 |
| --- | --- |
| scope | 立项，旧能力差异、角色、优先级 |
| prototype | 原型评审，同场景可点击方案和差异 |
| policy | 规则与数据，脱敏分布、影响人数、反例 |
| first_run | 首个可运行版本，入口、角色、步骤、缺口 |
| final_acceptance | 最终验收，独立证据、风险、发布和回退方案 |

decision.resolve 提交 decision_id、choice_id、expected_revision、reason。Hub 原子检查授权、当前绑定版本、pending 和选项合法性。旧版报 revision_conflict，提示刷新差异并重新确认。同版不同请求仅首个成功，后来者报 already_resolved。decision.resolved 记录版本、选择、操作者、时间和理由。旧批准保留审计。任务、提交、原型或关键输入变化时更新绑定并升 revision，恢复 pending。无关进度不升 revision。

只暂停 blocks 中依赖该决定的后续动作，运行中任务到相应检查点再停。批准仅解除该项等待，驳回只退回关联任务。其他依赖仍生效。deadline 只触发可合并提醒。人工批准不能代替独立验收、终端原生权限确认或合并授权。禁止模拟按键批准命令。

## 5. 独立交付与预留清单

以下字段名仅作扩展建议。新增能力需协商，旧端忽略可选展示字段，缺安全前置则禁止相关操作。

### R1 独立于 Room 发布

- Room 预览标明范围，提供“打开完整终端”。终端再提供“查看回复记录”。只传不透明会话引用，目标端重新验证用户、工作区和会话绑定。无法确认则拒读。peek、Room 成员资格和附件权限均不授予私人记录访问权。
- Phantom 本机首接 Codex 只读适配，按消息类型、角色、公开最终阶段、文本类型白名单过滤。禁止浏览器指定路径。首屏最近 20 条，游标向前分页、分段读取和增量索引。显示来源、时间、最早可恢复位置。无结构化记录时明确标记本机终端快照，不猜消息边界、不执行 ANSI。
- 原始 Markdown 支持全文搜索、跳上一条、复制、单条预览导出。默认禁止裸 HTML、脚本、远程图片和自动外链请求。用户上翻时仅提示新增条数。正文不进入 Hub 或诊断日志。诊断列出视图、有效行数、滚动位置、rmux 历史量与上限、替代屏幕、重连时间和回放范围，缺失显示未知。
- 独立验收长回复首尾标记、2,000 行边界、超出 rmux 留存、中文折行、表格和代码块。在持续输出、切面板、刷新、断网重连和跨设备重新附着后复查。导出与原文一致，跨用户和跨工作区拒读，打开记录不阻塞终端。

### R2/R3 后续细化与 R4

| 扩展点 | 保留的行为和验收条件 |
| --- | --- |
| phase、merge_sha、cleanup_status | 需要时细分待规划、设计中、待评审、可执行、进行中、已提交、验收中、已验收、已合并。小修复可跳过设计，分析与原型验收后可结束。保留退回原因和恢复条件 |
| context_refs | 版本化需求、原型、数据字典、接口契约、验收用例、架构决定。列差异、受影响任务与原裁决，关键变化触发 R3 失效。多方案卡保留选项、影响与授权 |
| availability、quota、source、observed_at | 区分在线、忙碌、等待确认、额度耗尽、断线、未知。只用提供方允许读取的额度信号或本人报告，标注来源和更新时间。按依赖和可用性推荐，负责人决定改派 |
| worktree_id、cleanup_report | 写任务默认独立工作树。清理前重查目标分支包含提交、未提交文件、忽略文件中的本地配置、锁、占用进程。列出候选，首次用户确认。证据缺失或风险未解除不得清理。保留分支和主仓库，不强删 |
| patch_ref、replay_evidence | 自动收集补丁、基线、构建和测试证据，在隔离环境验证应用与重放。开发者提交，独立验收人退回或接受，合并另查仓库权限 |
| collaboration_mode | 小修复单人执行。并行原型在评审前互不可见，服务端隔离证据。逆向分析和批量测试按范围分片。领域模型和跨模块契约指定统一裁决人 |
| 独立仓 | 先以同仓 crate、独立构建、双模契约测试验证解耦。若发布周期、维护权或外部消费者需要独立版本，再拆仓。保留协议版本、兼容矩阵、共享样例、迁移回退和嵌入 API，迁仓不强制切部署 |

### 发布与试点

回复记录与任务协议分别可关闭。先单机，再两种操作系统跨机验证混合版本、断线、Hub 重启、326 号任务丢失、附件损坏、丢回执、重复点击和旧轮次迟交。降级保留聊天、终端、附件和已存任务只读，停新派发，恢复前核对未决项。R3 验证原型和数据口径可独立推进。R4 从创建工作树到安全清理走通，未合入、有本地资料或仍在使用的目录必须保留。

用 Integrated-Talent 员工档案试点。不同 Agent 分别提取旧需求、制作原型、审查数据可用性。人确认原型与口径后派前后端任务，未参与实现者按同一员工跨角色复验。单机多 Agent 与跨机 Room 固定任务范围、数据集、模型预算、验收标准。比较总耗时、人工分钟、等待时间、重复投递和执行次数、首次通过率、返工次数、模型成本与验收遗漏。先建立基线，再决定是否自动调度。用户应能找到完整回复、确认谁接单、看清待决事项。

## 6. 样例回放与自检

[样例正本](room-v2-fixtures.json) 同步至 .phantom/handoff/room-v2-fixtures.json。每个 cases 项独立重置，resume 继承指定用例末态，initial 补充其他任务。principals 的值依次是类型和权限。steps 按顺序执行，event 是提交后的输入，缺省省略产生它的上行请求。authenticated_as 是测试身份，result 是请求预期。fault、clock、cursor、replay_ids、features 是测试驱动输入，expect 是最终断言。不得把这些包装字段当成网络身份或命令。卡片场景从已有版本开始，单独验证裁决，不代表自动满足最终验收前置条件。

- terminal_success、terminal_crash、reconciled、lost_ack、attachment_retry 覆盖正常交付、写后崩溃、核对补证、回执遗失和附件重取。
- bot、replay、legacy、retry、return、cancel 覆盖非终端、旧轮次、重连、旧端、重复补发、退回和取消。
- race、stale、device_only、reopen、dependency、timeout、first_run、final_acceptance 覆盖五类决策、双端竞争、旧请求、权限、批准失效和局部暂停。

在仓库根目录运行以下检查。仅校验数据一致性，服务实现仍需实际故障注入和越权测试。

```sh
python3 - <<'PY'
import json, hashlib
from pathlib import Path
f = json.loads(Path('docs/contracts/room-v2-fixtures.json').read_text())
versions, categories, ids = {}, set(), set()
seq = 0
for c in f['cases']:
    version = versions[c['resume']] if 'resume' in c else 0
    requests = {}
    for step in c['steps']:
        if 'command' in step:
            cmd = step['command']
            key = step['authenticated_as'], cmd['request_id']
            if key in requests:
                assert step['result'] == ('replay' if requests[key] == cmd else 'idempotency_conflict')
            else:
                assert cmd.get('expected_version', version) == version
                requests[key] = cmd
        if 'replay_ids' in step:
            assert set(step['replay_ids']) <= ids
        if 'event' not in step:
            continue
        e = step['event']
        version += 1
        assert e['version'] == version and e['seq'] > seq and e['event_id'] not in ids
        seq = e['seq']
        ids.add(e['event_id'])
        if e['kind'] == 'decision.opened':
            categories.add(e['data']['category'])
        if e['kind'] == 'artifact_verified':
            raw = f['artifact_utf8'].encode()
            assert len(raw) == e['data']['bytes'] and hashlib.sha256(raw).hexdigest() == e['data']['sha256']
    versions[c['name']] = version
assert categories == {'scope','prototype','policy','first_run','final_acceptance'}
assert len(versions) == len(f['cases']) == 19
print(len(versions), len(ids))
PY
```
