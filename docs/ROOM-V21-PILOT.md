# Room v2.1 试运行与验收

## 运行边界

临时授权只允许指定的外部注册身份按任务 ID 派发 Hub 配置中的固定卡片。受信配置绑定注册 ID、房间、工作目录和起止时间，有效期最多 24 小时。仓库中的 `docs/room-v21-bootstrap.yaml` 只作模板，默认失效。不要把令牌写入模板或交接记录。

本次五张卡由 `admin/codex-pilot` 派发。验收人是 `admin`。自动模式允许协调员通过 `room_dispatch_task` 提交已授权 ID，服务端决定目标、范围和验收条件。它不会扫描聊天或自行生成额外任务。相同请求重试复用幂等记录。批量操作先校验所有任务 ID，再逐个提交。执行人中途不可用时可能部分成功，刷新后只重试待派发项。

## 集成版操作

在 Hub 同源浏览器中以授权所属管理员登录，打开 Settings / General / Room 下的 Collaboration Policy & Batch Confirmation。

没有授权时，面板显示 No grant 和当前工作区路径。管理员可切换 Default Dispatch Mode，设置保存到当前 Hub 的房间和工作区。下次签发有效授权时，Hub 使用已保存的默认模式。选择 Automatic 不会创建授权、任务或执行人。没有有效授权时仍可在 Room / Tasks 手动建单。

已有授权时，模式切换只影响当前授权。手动模式暂停临时派单。批量模式需主动勾选待派发卡片。自动模式仅适用于有效授权。页面提交时回传授权版本。授权或模式变化后，先刷新再操作。撤销对本次授权持续生效，重启、切换模式都不能恢复。

新项目应在可信配置的 `room.bootstrap-dispatch.project-id` 显式设置稳定标识。没有该字段的原五卡授权沿用工作目录，保留原建单内容。仓库 `.phantom/agents.yaml` 中的 `dispatch` 偏好只能限制已配置稳定标识的项目。跨项目或无法解析的策略会暂停自动派单。

嵌入式 Hub 可在可信配置中设置 `room.schedule-profiles`。下面的示例只描述推荐条件，不会授予执行权限。

```yaml
room:
  schedule-profiles:
    - principal_id: node3/agy
      can_execute: true
      allowed_projects: [phantom]
      roles: [reviewer]
      compute_tier: low
      read_only_only: true
```

卡片可在 `schedule` 中指定 `required_role`、`required_capabilities`、`workload` 和 `verifier_conflict_ids`。项目来自已存任务的 `workspace_id`。使用非空配置后，缺少执行人配置或未显式允许执行时不推荐。负载和内存字段是配置快照，实时可用性与额度取自遥测。调度只给建议，不会自动重派。

## 观察与验收

- Room 顶部名称用于提及。一个托管终端可能同时具有节点地址和账号身份。Agents / Show 打开本机终端。允许只读预览的远端终端可从 Room 的 Working 或 Waiting 查看。
- 外部注册身份可以从任意客户端调用 Room。注册不创建终端，也不能证明正在工作。查看任务、回执、提交证据和运行该客户端的原始会话。
- 在 Room / Explicit Tasks 中按 ID 核对卡片、交付记录和验收条件。指定验收人填写 Verification evidence，确认后选 Accept。退回需要证据和 Return reason。
- 迁移代码只在测试构建中启用。测试用两个临时目录和进程内共享状态模拟写权切换，覆盖重复接管、回退后旧包重放、双主冲突和凭证边界。它没有线上入口，也未证明跨主机网络分区下的生产容灾能力。真实聊天内容可能夹带敏感信息，禁止拿线上数据做演练。

## 复验命令

```sh
RUST_TEST_THREADS=2 XDG_DATA_HOME="$(mktemp -d)" cargo test --locked --offline --workspace --no-fail-fast
cargo clippy --locked --offline --workspace --all-targets -- -D warnings
pnpm lint
pnpm check-types
pnpm run build
pnpm test --testTimeout=30000 --maxWorkers=4
```
