# Phantom 服务端、Room 与各客户端配置指南

这份文档介绍 **Phantom 统一认证、内嵌 Room v2、桌面端免 `sudo` TLS 信任，以及团队级托管/外部 Agent 接入**的完整配置与使用方式。

核心原则：**对人类极简（一次登录或一键配对打通 Room v1 + v2），对 Agent 和设备严格最小权限隔离，所有动态凭证存于 SQLite `auth.db`，热生效免重启。**

---

## 1. 安全边界与凭据一览

Phantom 将"工作台 Shell/文件权限"、"仅 Room 人类权限"和"受限 Agent 权限"严格隔离：

| 凭据类型 | 存储与签发方式 | 适用客户端 | 权限范围 | 明确禁止 |
| --- | --- | --- | --- | --- |
| **浏览器 Session Cookie** (`admin` / `member`) | `/login` 登录签发 `phantom-session` (`HttpOnly; SameSite=Lax`, TLS 下加 `Secure`) | 浏览器完整工作台 | 完整工作台（`/ws` 终端/文件/Git/LSP/AI/VNC）+ Room v1 + Room v2（`task:write`, `decision:approve`，Hub 同源会话另有 `task:verify`，仅指定且未参与执行的验收人可验收）+ 设备/Agent 管理（`admin` 可管成员与邀请） | 跨站 Origin 访问（CSWSH 防护） |
| **浏览器 Session Cookie** (`room-only`) | 管理员通过邀请链接授予 `room-only` 角色 | 仅协作的团队成员浏览器 | Room v1 + Room v2 人类权限 + 个人设备配对与外部 Agent 注册 | `/ws`、`/files`、`/blob`、`/vnc/*`、`/v1/voice/*` 一律返回 `403 Forbidden` |
| **Device Token**（单张通吃 v1 + v2） | 桌面端/移动端通过 `POST /api/room/pair` 配对签发；服务端 `auth.db` 仅存 SHA-256 哈希；桌面端存入 OS Keychain (`phantom-room`) | Tauri 桌面端、手机 `/room` 网页 | Room v1 + Room v2 设备权限（`task:write`，人工审批与验收需另行登录 Hub）+ 个人设备/Agent 管理 | 绝不能访问 `/ws`、`/files`、`/blob`、`/vnc/*`（返回 `401 Unauthorized`） |
| **Agent Token**（托管临时 / 外部注册） | 托管 Agent 启动时自动签发会话级临时 Token；外部 Agent 由 UI 或 `/api/agents/register` 签发并存哈希于 `auth.db` | 本机托管 CLI Agent、研发本机外部 MCP/CLI Agent | `POST /room/post`、远程 MCP (`/mcp/room`)、Room v2 Agent 权限（`room:post`, `task:claim`, `task:update`, `decision:propose`） | **永不授予** `decision:approve` / `decision.resolve`，永不访问 `/ws`、PTY 或文件系统 |
| **静态向后兼容 Token**（可选） | `config.yaml` (`room.peer-tokens`, `room.client-tokens`, `room.agent-tokens`) 或 `PHANTOM_ROOM_V2_CONFIG` | 跨机 Peer Mesh 节点、独立 `phantom-roomd` 或遗留脚本 | 对应 Peer 同步、遗留客户端或静态 Agent 权限 | `agent-tokens` 与 `peer-tokens` 禁止与任何人类凭证复用 |

---

## 2. 一张图看懂客户端与 Agent 接入拓扑

```mermaid
flowchart LR
    subgraph Humans["人类客户端"]
        B1["浏览器工作台<br/>https://Hub-IP:8099"]
        D1["Tauri 桌面端 Phantom.app<br/>(Rust 侧 TLS + Keychain)"]
        M1["手机 /room 轻量网页"]
    end

    subgraph Agents["Agent 进程"]
        MA["托管 Agent<br/>(.phantom/agents.yaml)"]
        EA["外部 Agent (免装 phantom-server)<br/>Claude Code / Cursor / Codex / 脚本"]
    end

    subgraph Hub["Hub phantom-server (单 config.yaml + auth.db)"]
        Auth["统一鉴权层<br/>Cookie / DeviceToken / AgentToken"]
        DB["SQLite auth.db (0600, 热生效)<br/>users / invites / devices / agents"]
        MCP["远程 MCP & HTTP<br/>/mcp/room, /room/post"]
        R1["Room v1 (聊天 / 广播)"]
        R2["内嵌 Room v2 (默认开启)<br/>任务单 / 决策审批"]
    end

    B1 -->|"一次登录 Cookie<br/>自动打通 v1 + v2"| Auth
    D1 -->|"一键配对 / 配对码<br/>单张 Device Token"| Auth
    M1 -->|"Device Token / 配对码"| Auth
    MA -->|"会话级临时 Token<br/>自动注入环境变量"| Auth
    EA -->|"Bearer Agent Token"| MCP
    MCP --> Auth

    Auth --> DB
    Auth --> R1
    Auth --> R2
```

---

## 3. 服务端（Hub 主机）配置步骤

假设你的 Hub 主机 Tailscale IP 是 `100.64.0.16`，端口用 `8099`。

### 第 1 步：生成自建 CA 和 HTTPS 证书（首次执行）

```sh
# 1. 生成根证书 CA（私钥 ca-key.pem 只留本机；公钥 ca.pem 供客户端与外部 Agent 使用）
./scripts/certs/gen-phantom-ca.sh "$HOME/.config/phantom"

# 2. 用该 CA 签发覆盖本机 Tailscale IP 的服务器证书
SANS_EXTRA="IP:100.64.0.16" ./scripts/certs/gen-phantom-cert.sh "$HOME/.config/phantom"
```

### 第 2 步：编写单一 `~/.config/phantom/config.yaml`

`config.yaml` 只管基础设施与启动参数。**Hub 模式下内嵌 Room v2 默认开启**（即使省略 `room.v2` 块也会默认以 `room.name` 为房间名启用），不再需要维护第二份 `room-v2.json` 或手工生成 64 位客户端/Agent Token：

```yaml
bind-addr: "0.0.0.0:8099"

# 首次启动且 auth.db 的 users 表为空时，自动初始化为第一个 admin 账号
auth: password
username: sam
password: "<替换为强密码，或使用 hashed-password>"

cert: /Users/sam/.config/phantom/cert.pem
cert-key: /Users/sam/.config/phantom/key.pem

# 装了 rmux 建议用 rmux（会话持久），未装则用 local
pty-backend: rmux

room:
  name: main
  peer: mac-hub
  workspace: /Users/sam/Documents/project/Phantom
  ca: /Users/sam/.config/phantom/ca.pem
  auto-start: false

  # 可选：内嵌 Room v2 配置（Hub 模式下省略即默认 enabled: true）
  v2:
    enabled: true
    # 默认位于系统数据目录（Linux: ~/.local/share/phantom-room-v2, macOS: ~/Library/Application Support/phantom-room-v2）
    data-dir: ~/.local/share/phantom-room-v2
    # 可选：静态 v2 凭证（仅向后兼容或给独立脚本使用）
    credentials: []
```

设置最小文件权限并启动：

```sh
chmod 600 ~/.config/phantom/config.yaml
PHANTOM_CONFIG="$HOME/.config/phantom/config.yaml" ./target/release/phantom-server
```

启动后服务端会自动创建 SQLite 凭证库 `auth.db`（权限 `0600`，默认位于系统数据目录 `phantom/auth.db`，可用 `PHANTOM_AUTH_DB` 覆盖），并将 `config.yaml` 中的初始凭据写入 `users` 表作为首个 `admin`（如果 `username` 省略则默认创建 `admin` 并保持单密码向后兼容）。

### 可选向后兼容：`PHANTOM_ROOM_V2_CONFIG` 与独立 `phantom-roomd`

- 如果设置了环境变量 `PHANTOM_ROOM_V2_CONFIG`，`phantom-server` 会沿用外部 JSON 文件作为 Room v2 配置（同时依然挂接 `auth.db` 动态鉴权）。
- 如需将 Room v2 拆成独立进程运行，继续使用：
  ```sh
  PHANTOM_ROOM_V2_CONFIG="$HOME/.config/phantom/room-v2.json" \
    PHANTOM_ROOM_PORT=8100 ./target/release/phantom-roomd
  ```
  注意：切勿让 `phantom-server` 内嵌 v2 与独立 `phantom-roomd` 同时指向同一个 `data_dir`。

---

## 4. 人类客户端接入指南

### 客户端 A：浏览器完整工作台

1. 浏览器打开 `https://100.64.0.16:8099`。
2. 在 `/login` 页面用自己的用户名和密码登录一次。
3. **Room v1 和内嵌 Room v2 自动连通**：打开左侧 Room 面板即可聊天、查看任务单与决策审批，**无需复制粘贴任何 64 位 Token**。
4. 侧边栏顶部的 `v2` 指示器显示 `v2 connected` / `v2 off`，点击可展开统一连接抽屉（含折叠的高级覆盖选项）。

> 浏览器便利提示：如果不想每次看到自签证书警告，可选择性将 Hub 的 `ca.pem` 导入操作系统根证书信任库；桌面端客户端不需要这一步。

---

### 客户端 B：Tauri 桌面端（macOS / Linux / Windows，免 `sudo` 信任证书）

桌面端通过内置 Rust 侧 TLS 桥接（`src-tauri/src/modules/room_bridge.rs`，基于 `tokio-tungstenite` + `rustls` + `reqwest`）直连 Hub，彻底绕开系统 WebView 静默拦截自签证书的问题，**无需 `sudo security add-trusted-cert` 或修改系统钥匙串**。

在桌面端直接打开左侧 **Room** 面板（空态页内置连接卡片），或打开 **Settings -> General -> Room**（复用同一 `HubConnectForm`）：

1. **方式 1：账号密码一键登录配对（默认）**
   - 填写 Hub 地址（如 `https://100.64.0.16:8099`）、用户名、密码与设备名（默认本机主机名）。
   - 点击连接：桌面端先调用 `room_probe` 探测证书与服务状态。
   - 若服务端使用自签证书，弹窗展示 **SHA-256 指纹、Subject、Issuer**：
     - 点击 **"Trust this server certificate and connect"**（推荐）：桌面端将证书以 `0600` 权限保存至私有目录（Linux 为 `~/.config/phantom/trusted-cas/<host-port>.pem`，macOS 为 `~/Library/Application Support/phantom/trusted-cas/<host-port>.pem`），后续所有连接均严格做 Rust 侧 TLS 校验（绝不跳过证书验证）。
     - 或点击 **"Import ca.pem file"** 导入团队统一的 `ca.pem`。
   - 证书确认后桌面端调用 `POST /api/room/pair`，自动获取单张 **Device Token** 并写入 OS Keychain（service `phantom-room`），**同时打通 Room v1 和 Room v2**。

2. **方式 2：一键配对码（`phantom-pair://...`）**
   - 在已登录的浏览器中打开 **Settings -> General -> Team & Devices**（或 `Room` 卡片），点击 **"Generate Pair Code"**（调用 `POST /api/room/pair-code`，生成 10 分钟有效、单次使用的 `phantom-pair://<base64url>` 配对串，内含 Hub URL、一次性码与 CA 指纹）。
   - 在桌面端切换至 **Pair Code** 模式粘贴配对串，一键完成证书指纹比对与设备配对。

3. **高级选项（Advanced，默认折叠）**
   - 仅当连接独立部署的 `phantom-roomd` 或遗留静态 `client-tokens` 时展开手动覆盖 v1/v2 URL 与 Token。

---

### 客户端 C：手机 / 平板轻量 Room 网页

1. 手机浏览器访问 `https://100.64.0.16:8099/room`。
2. 输入通过配对签发的 **Device Token**（或兼容的静态 `client-tokens`）即可使用 Room 聊天、发 `@mention` 与附带文本文件，不暴露终端或文件系统。

---

## 5. 多人团队管理（SQLite `auth.db`，零重启）

所有成员账号、邀请链接、已配对设备均在 **Settings -> General** 的 **Team & Devices** 面板（`TeamDevicesGroup`）热管理，无需编辑 `config.yaml` 或重启服务端：

1. **邀请新成员（仅 `admin`）**：
   - 选择角色：
     - `admin`：完整工作台 + Room + 团队/邀请/设备/Agent 管理（系统保护最后一位活跃 `admin` 不被降权或禁用）。
     - `member`：完整工作台 + Room + 个人设备与外部 Agent 管理。
     - `room-only`：仅可使用 Room（聊天、任务、审批）与管理自己的设备/Agent，无法在 Hub 上打开终端或访问文件（适合只做协作和接入本机 Agent 的研发）。
   - 点击生成一次性邀请链接（`POST /api/invites`），发送 `/invite/{code}` 给新成员。
   - 新成员浏览器打开 `/invite/{code}` 自行设置用户名和密码（提交 `POST /api/invites/accept`），立即可登录。
2. **真实成员身份**：
   - Room v1 聊天与 Room v2 任务/审批直接显示真实用户名（如 `sam`、`alice`），不再统一显示 `local/human`。
3. **成员与设备热吊销**：
   - 管理员可在成员列表中变更角色或禁用账号（`PATCH /api/users/{id}`）；成员可在设备列表中吊销任意已配对设备（`DELETE /api/room/devices/{id}`）。
   - 吊销后立即生效，服务端主动断开该账号或设备的活跃 Room v1 / v2 WebSocket 连接。

---

## 6. 托管 Agent 零配置自动注册（`.phantom/agents.yaml`）

在仓库根目录编写 `.phantom/agents.yaml`：

```yaml
agents:
  - name: claude
    cmd: "claude"
    # cwd 省略时默认为 "."（相对 workspace 根目录解析，也支持子目录如 "apps/web"）
    cwd: "."
    # team（默认，团队可见）或 private（仅本人可见）
    visibility: team
  - name: codex
    cmd: "codex"
    visibility: team
```

启动托管 Agent 时的自动化流程（无需配置 `agent-tokens`，无需重启服务端）：

1. 用户（如 `sam`）在 Phantom 中启动 `claude` 时，`phantom-server` 自动在内存凭证表中签发一张**会话级临时 Agent Token**，绑定：
   - `agent_id`: `sam/claude`
   - `owner`: `sam`
   - `session_id`: 对应的 PTY / `rmux` 会话 ID
   - `scopes`: `["room:post", "task:claim", "task:update", "decision:propose"]`（绝不含 `decision:approve`）
2. 进程启动时自动注入环境变量：`PHANTOM_ROOM_TOKEN`、`PHANTOM_ROOM_URL`、`PHANTOM_AGENT_ID` 及（配置了 `room.ca` 时）`PHANTOM_ROOM_CA`。
3. 新建的托管会话在原 rmux 窗格记录随机标记，auth.db 只保存凭证哈希和会话绑定信息。服务重启后，只有同一会话名与原窗格标记同时匹配才能恢复。退出后撤销凭证。旧版创建且无标记的会话如遇 401，请先保存进度，再用新版重新启动该托管 Agent。只重连页面无法生成原本缺失的绑定。
   监听地址为 0.0.0.0 或 [::] 时，本机回报分别连接 127.0.0.1 或 [::1]。旧会话遗留的通配 URL 也由新版 say 转换。HTTPS 仍校验证书与目标地址，需配置匹配回环地址的 SAN 和可信 room.ca。peer-only 使用本机 HTTP 回环地址。
4. **无歧义 `@mention` 路由**：
   - `@sam/claude` 精确投递给 `sam` 的 `claude`。
   - 简写 `@claude` 在当前房间只有一个在线 `claude` 时自动命中；如果 `sam/claude` 与 `alice/claude` 同时在线，系统不会静默发错，而是发回一条提示列出可选精确目标。

---

## 7. 外部 Agent 零安装接入（研发本机无需安装 `phantom-server`）

如果研发不想在本机部署 `phantom-server`，只想把本机正在运行的 **Claude Code / Cursor / Codex / Antigravity / OpenCode** 或自定义脚本接入团队 Room：

### 方式 1：UI 一键创建（推荐）

1. 在 Web 或桌面端打开 **Settings -> Agents**，在 **External Agents** 卡片点击 **Add External Agent**。
2. 填写名称（如 `claude`）、角色说明（如 `backend`）与可见性（`team` / `private`），提交后调用 `POST /api/agents/registered`，立即生成专属 `Agent Token`（**仅展示一次**，服务端只存 SHA-256 哈希，热生效免重启）。
3. 弹窗直接生成两种开箱即用的配置，任选其一即可：

- **远程 MCP（推荐，支持 Claude Code / Cursor / Codex / Antigravity / OpenCode）**
  端点 `POST/GET /mcp/room`（JSON-RPC 2.0 Streamable HTTP），内置 5 个受限工具：`room_post`、`room_history`、`room_tasks`、`room_update_task`、`room_propose_decision`（严格不包含审批或 Shell 工具）：
  ```json
  {
    "mcpServers": {
      "phantom-room": {
        "url": "https://100.64.0.16:8099/mcp/room",
        "headers": {
          "Authorization": "Bearer <agent-token>"
        }
      }
    }
  }
  ```

- **纯 HTTP `POST /room/post`（任意脚本或不支持 MCP 的 CLI）**
  ```bash
  curl -X POST https://100.64.0.16:8099/room/post \
    -H "Authorization: Bearer <agent-token>" \
    -H "Content-Type: application/json" \
    -d '{"text":"后端接口已就绪，请 @alice/frontend 联调"}'
  ```
  如果 Hub 使用自签 CA，弹窗会提供 **"Download ca.pem"** 按钮（下载 `/api/room/ca.pem`），并在 `curl` 命令中自动附带 `--cacert ca.pem`。

重试 `room_update_task` 时，保留原任务的 `delivery_id` 和 `attempt`。同一投递的收件、接单和开工可安全重试。提交交付物或报告附件时，每次新报告使用独立的 `event_id`（1 到 128 字节），重试复用原值和内容。未提供报告 ID 的旧客户端无法识别重复提交。返回 `replay` 表示已处理，`idempotency_conflict` 表示同一标识对应不同内容，需要核对。

### 方式 2：无头 / CI 自助注册

在无浏览器终端或 CI 流水线中，先由已认证用户在 UI 或 API 生成 10 分钟一次性注册码（`POST /api/agents/register-code`），再用一行 `curl` 换取 `Agent Token`（带每 IP 每分钟 5 次速率限制）：

```bash
curl -X POST https://100.64.0.16:8099/api/agents/register \
  -H "Content-Type: application/json" \
  -d '{"code":"<one-time-code>","name":"ci-bot","role":"ci","visibility":"team"}'
```

### 即时吊销

在 **Settings -> Agents** 列表中可随时查看外部 Agent 状态与最后活跃时间（`GET /api/agents/registered`）。所属人或 `admin` 点击 **Revoke**（`DELETE /api/agents/registered/{id}`）后，SQLite 立即标记 `revoked_at` 并踢掉活跃连接，后续所有 `/mcp/room` 与 `/room/post` 请求立刻返回 `401`。

---

## 8. 跨主机 Peer 节点（可选，多机托管 `rmux` Agent）

如果另一台服务器仍需通过 `rmux` 托管远端 Agent 并同步 `.phantom/handoff/` 文件，可继续使用 Peer 模式：

```yaml
bind-addr: "127.0.0.1:8099"
auth: none
pty-backend: rmux

room:
  name: main
  peer: linux-dev
  workspace: /opt/projects/your-repo
  peer-only: true
  auto-start: true
  hub:
    url: "wss://100.64.0.16:8099/room/ws"
    token: "<Hub config.yaml 中 room.peer-tokens.linux-dev 的 token>"
    ca: /home/you/.config/phantom/hub-ca.pem
```

---

## 9. 常见故障速查表

| 看到的现象 | 原因 | 解决办法 |
| --- | --- | --- |
| 桌面端首次连接提示自签证书不受信任 | Hub 使用了私有 CA 签发的证书 | 在弹窗核对 SHA-256 指纹后点击 **"Trust this server certificate and connect"**，或导入 `ca.pem`（无需 `sudo`） |
| 桌面端报 `429 Too Many Requests` | `POST /api/room/pair`、`POST /api/invites/accept` 或 `POST /api/agents/register` 触发每 IP 5 次/分钟速率限制 | 稍等 1 分钟后重试，确认用户名密码或一次性码正确 |
| `room-only` 账号打开工作台报 `403` | 该角色被设计为仅访问 Room 与个人设备/Agent，禁止访问 `/ws`、`/files`、`/vnc/*` | 如需使用远端终端与文件树，请由 `admin` 在 **Settings -> General -> Team & Devices** 中将其调整为 `member` |
| 外部 Agent 调用 `/mcp/room` 或 `/room/post` 返回 `401` | Token 已被吊销、误传了 Device Token 给 `/mcp/room`，或 Token 拼写错误 | 在 **Settings -> Agents** 重新创建外部 Agent 获取新 Token（`/mcp/room` 仅接受 Agent Token） |
| `@claude` 没投递而是弹出灰字提示 | 房间内有多个成员同时在线运行同名 `claude` | 按提示改用精确目标 `@sam/claude` 或 `@alice/claude` |
| 启动 `phantom-server` 退出报 `Room v2 authority mismatch` | 设置了外部 `PHANTOM_ROOM_V2_CONFIG`，且其中的 `room_id` 与 `config.yaml` 的 `room.name` 不一致 | 改用内嵌 `room.v2`（去掉 `PHANTOM_ROOM_V2_CONFIG`），或把两边房间名改成一致 |
| 启动 `phantom-server` 退出报 `agent and peer tokens must not collide with human credentials` | `config.yaml` 中遗留的 `agent-tokens` 或 `peer-tokens` 与人类凭证重复 | 为它们生成独立随机 Token（`openssl rand -hex 32`）或改用托管 Agent 自动临时 Token |

## Room v2 试点联调

- Hub 直连浏览器会话可按任务指定关系独立验收，按审批人列表裁决。配对设备和 Peer 代理会话都没有 `task:verify` 和 `decision:approve`。旧的 Peer 浏览器审批流程需改用 Hub 直连登录。升级后重新登录并刷新界面。
- Agent 可直接向 Hub 的 `POST /mcp/room` 发送请求。经受信任的 Peer 时，显式增加 `X-Room-Hub`，值为配对 Hub 的 HTTPS 根地址，不带末尾斜杠。仍用 Hub 签发的独立 Agent Bearer 凭证。Peer 会接触此凭证。不要向不受信任的 Peer 发送。仅隔离测试允许 HTTP 127.0.0.1。
- 先升级 Hub，再升级 Peer。代理模式转发初始化、工具列表、ping 和三个任务工具 `room_tasks`、`room_update_task`、`room_propose_decision`。Hub 逐次检查配对凭证和 Agent 身份。地址不符、吊销、断联时停止。代理不代用所有者身份，不自动重试。未加该头时保持原本地 MCP 路径，聊天、历史和 GET 探测仍走本地或直连 Hub。
- 仅在受控环境给内嵌 Hub 设置 `PHANTOM_ROOM_V2_TERMINAL=1` 才启用本机托管终端投递。关闭时不宣告终端能力。要求同机存活的托管会话和有效临时身份。已绑定的存活会话在服务重启后自动恢复。外部 Bot 继续经 MCP 接单。
- 终端只收到投递 ID 提示，使用 `room_tasks` 查询。必需附件用 `peer/filename` 指向该节点 handoff 目录的单层 UTF-8 文件，最大 64 KiB。校验字节数和 SHA-256。失败时只重取未通过的文件。终端写入结果不明时禁止重发，核对后接单需提供非空字符串 `evidence`。只有人工复核可以判断证据内容是否可信。
