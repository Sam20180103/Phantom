# Room v2 服务

默认不启用。启用后，内嵌服务和独立进程共用同一套协议和存储。每个进程管理一个房间。当前独立进程只承载 v2 任务和裁决，v1 聊天、终端和本地附件仍由 phantom-server 承载。没有自动迁移或升主。

## 本机试运行

将以下 JSON 保存到工作区之外，仅允许运行服务的用户读取。替换每个占位符，分别使用独立随机凭证（例如逐次运行 `openssl rand -hex 32`），不要使用 v1 的 client、peer 或 agent token。使用仅服务用户可读写的本地目录，禁止通过共享盘多机打开同一 SQLite 文件。

```json
{
  "room_id": "main",
  "data_dir": "/absolute/private/room-data",
  "credentials": [
    {"token":"<operator>","principal":{"principal_id":"alice","kind":"human","scopes":["task:write","decision:approve"]}},
    {"token":"<reviewer>","principal":{"principal_id":"qa","kind":"agent","scopes":["task:verify"]}},
    {"token":"<bot>","principal":{"principal_id":"myclaw","kind":"external_bot","scopes":[]},"features":["task.v2","artifact.sha256"]},
    {"token":"<terminal>","principal":{"principal_id":"node13/codex","kind":"agent","scopes":[]},"features":["task.v2","artifact.sha256","terminal.inject"]}
  ]
}
```

- 独立模式运行 `PHANTOM_ROOM_V2_CONFIG=/absolute/private/room.json cargo run -p phantom-room --bin phantom-roomd`。默认仅监听 127.0.0.1:8100，端口由 PHANTOM_ROOM_PORT 设置，0 为临时端口。远程连接应经过独立的 TLS 反向代理，保留 WebSocket 升级和子协议头。
- 内嵌模式仅在作为 Hub 的 phantom-server 进程上设置 PHANTOM_ROOM_V2_CONFIG，room_id 必须与现有 Room 一致。peer 和 peer-only 模式不打开写主。配置启动时读取，变更凭证需重启。移除变量并重启可关闭内嵌 v2。切换模式前先停止旧写主，核对未决任务，保留完整数据目录及 WAL。
- v1 继续使用原有连接。v2 单独连接 /room/client，执行节点也可连接 /room/ws。要求子协议 `room.v2`。服务不从浏览器 Cookie 推断人类身份。人工凭证只能交给对应操作者，设备凭证不得替代人工凭证。任务可见范围为创建者、当前接收者、指定验收人、授权审批人。

## 帧和执行约束

1. 首帧在 5 秒内发送 `{"v":2,"kind":"hello","room_id":"main","token":"<operator>","features":["task.v2","decision.v2","artifact.sha256"]}`。响应含 features 和 principal。执行端应声明配置中的全部能力。未登记任务能力的目标拒绝派单。
2. 发送 `{"v":2,"kind":"sync","room_id":"main","after":0}`。服务器按序推送 `{"kind":"event","event":{...}}`，用 `{"kind":"synced","after":2,...}` 标记水位并继续订阅。切换身份后从 0 重建。事件历史当前完整保留。
3. 使用 [契约](../../docs/contracts/room-v2-contract.md) 的 command 或 receipt 对象，分别包在同名字段中，外层 kind 为 command 或 receipt。响应 kind 为 write_response。创建时可指定 verifier，未指定时创建者可以用 task.set_verifier 和 data.verifier 指定独立验收人。当前只支持已完成的前置任务和绑定单个任务的决策卡。
4. 执行端仅消费 dispatch，重连可能收到相同 delivery_id。同步事件不可触发执行。节点必须先持久化去重并回报 peer_stored，再按协议校验本机附件、登记注入意图、执行和回报。reconcile 仅查询证据。Hub 核对摘要和回执顺序，不读取附件或操作终端。声明执行能力前需部署具备这些行为的接收端。现有 v1 节点不会自动执行 v2 任务。

运行 `cargo test -p phantom-room -p phantom-server`。独立和内嵌测试使用临时配置与回环端口。样例 e28 在原始文件中重复了 e30 的改派后信息。测试按 e29 改派及 late1 的原始投递关系还原首次登记。
