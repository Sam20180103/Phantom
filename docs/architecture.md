# Phantom 系统架构设计文档

本文是 **Phantom** 的完整系统架构说明书，力求用最直白、无黑话的语言讲清楚：整个项目是怎么分层的、每个目录和每个 Rust crate 负责什么、数据在浏览器/桌面端/服务端之间怎么流转、安全边界画在哪里，以及如何构建和部署。

相关配套文档：
- 工程约束与开发红线：[AGENTS.md](../AGENTS.md)
- 服务端、Room v1/v2 与各客户端配置指南：[room-and-client-setup.md](room-and-client-setup.md)
- 无头服务端配置、HTTPS、rmux 与多机 Mesh 运维：[crates/phantom-server/README.md](../crates/phantom-server/README.md)
- macOS 桌面端本地打包与连接远程 Room：[macos-build.md](macos-build.md)
- Room v2 协议契约与测试夹具：[contracts/room-v2-contract.md](contracts/room-v2-contract.md)

---

## 1. 一句话定位与核心设计哲学

**Phantom 是一个"Rust 共享内核 + 精准 WebAssembly 计算层 + 超薄 Web UI 皮肤"的跨端 AI 终端工作站。**

它用同一套代码同时支持两种运行形态：
1. **无头服务端模式（主力场景）**：在 Linux/macOS 主机上跑一个极轻量的 Rust 二进制 `phantom-server`（Axum + Rustls HTTPS/WebSocket），把远程主机的终端（支持 `rmux` 持久会话）、文件系统、Git、LSP 语言服务、VNC 远程桌面和多 Agent Room 协作通过浏览器暴露给任意电脑、平板或手机。
2. **原生桌面端模式**：用 Tauri 2 把同一份前端页面和同一个 `phantom-core` 打包成 macOS/Linux/Windows 桌面应用，直接通过本地 IPC 调 Rust，也可以作为客户端接入远程 Room Hub。

### 为什么坚持"Rust 核心 + 精准 WASM + Web UI 皮肤"？
- **不把 UI 搬进 Rust 自绘引擎**：浏览器生态里的 Tailwind CSS、shadcn/Radix 交互原语、CodeMirror 6 代码编辑器、虚拟滚动文件树、noVNC、中文输入法（IME）和移动端触摸手势，在视觉与体验上远胜现阶段的 Rust 自绘 GUI。
- **把"脑子和肌肉"彻底 Rust 化 / WASM 化**：
  - 凡是接触操作系统、进程、网络、权限、持久化的逻辑，全部放在原生 Rust crate（`phantom-core`、`phantom-room`、`phantom-ai`）里，桌面端和无头服务端 100% 复用。
  - 凡是跑在浏览器里的高频计算和共享协议（终端 VT 解析、二进制帧编解码、OSC 语义解析、路径安全校验、模糊搜索），编译成 WebAssembly（`ghostty-core` + `phantom-wasm`）在客户端零延迟执行。
  - 前端 `src/` 尽量做薄，只保留视图展示、交互状态和浏览器原生能力封装，并且严格遵守**"用不到就不加载"**的懒加载原则。

---

## 2. 全景目录结构（一眼看懂每个目录干什么）

```text
Phantom/
├── README.md                      # 项目总览与 60 秒快速上手
├── AGENTS.md                      # 工程规范、架构不变量与 AI 协作守则（唯一权威指南）
├── LICENSE / NOTICE               # Apache-2.0 许可证与上游 Terax v0.9.0 / Ghostty 开源声明
├── Cargo.toml / Cargo.lock        # Rust Workspace 唯一配置与锁文件（共 7 个 crate 成员）
├── package.json / pnpm-lock.yaml  # 前端与工作区配置（统一使用 pnpm 12）
├── pnpm-workspace.yaml            # 前端内部包工作区声明（packages/*）
├── vite.config.ts                 # 前端打包：自动区分浏览器版 dist/ 与桌面版 dist-tauri/
├── index.html / settings.html     # 主工作台与独立设置窗口入口
├── assets/                        # 品牌 SVG 图标资源
├── public/                        # 静态公共资源（logo.png、sw.js）
│
├── crates/                        # Rust 共享内核与服务集群（核心代码所在）
│   ├── phantom-protocol/          # [纯协议/无OS依赖] 二进制帧编解码、OSC解析、路径黑名单、模糊搜索
│   ├── phantom-wasm/              # [WASM绑定层] 把 phantom-protocol 导出给浏览器 (wasm32-unknown-unknown)
│   ├── phantom-core/              # [共享系统内核] PTY流控、文件系统、Git、LSP、Shell、SSRF代理、密钥
│   ├── phantom-ai/                # [AI纯Rust领域核] 13个Provider、读写黑名单与脱敏、工具审批、Turn状态机
│   ├── phantom-room/              # [独立协作引擎] Room v2 协议/事件存储/DynamicAuth/授权 + phantom-roomd 独立进程
│   └── phantom-server/            # [无头HTTPS/WS网关] 承载浏览器端、SQLite auth.db、rmux、VNC代理、Room Hub/Peer与远程MCP
│       └── src/
│           ├── main.rs / config.rs
│           ├── http/              # auth (多用户/配对/邀请/设备) / files / blob / ws / vnc / voice
│           ├── rpc/               # protocol + fs/git/lsp/net/shell/history/spaces/agent/ai_session 命令
│           ├── runtime/           # session / pty_stream / rmux_pty (托管Agent临时Token) / rmux_queries
│           ├── agents/            # registry / orchestrator / say
│           ├── room/              # credentials (SQLite auth.db) / agent_api / mcp (/mcp/room) / client / peer / commands / assistant / attach / http / store / page.html
│           └── templates/         # login.html / login_failed.html
│
├── src-tauri/                     # 极薄桌面端外壳（窗口/原生剪贴板/room_bridge Rust TLS 桥接与转发至 phantom-core）
│   ├── tauri.conf.json            # frontendDist 指向 ../dist-tauri，已彻底移除自动更新
│   ├── capabilities/              # 桌面端 Webview 最小权限白名单
│   └── src/                       # lib.rs + modules/*（含 room_bridge.rs 与薄命令转发）
│
├── packages/                      # pnpm 内部工作区包
│   ├── ghostty-core/              # Ghostty VT WASM 核心（SIMD + scalar 双产物）
│   └── phantom-wasm/              # @phantom/wasm：TypeScript 类型封装 + 纯 TS 兜底实现
│
├── src/                           # 超薄 Web UI 壳（三层清晰分离）
│   ├── main.tsx                   # 主应用入口
│   ├── app/                       # 顶层薄协调器（App.tsx 625行 + 8个专注 hooks + 布局组件 + 首屏预算测试）
│   ├── bridge/                    # 统一传输桥接层（浏览器 WS/HTTP <-> 桌面 Tauri IPC）
│   ├── shell/                     # 8个壳层模块（header/sidebar/statusbar/tabs/spaces/command-palette/shortcuts/theme）
│   ├── features/                  # 15个业务域（terminal/editor/explorer/git/ai/room/agents/orchestration/desktop/voice/preview/markdown/lsp/workspace/settings）
│   ├── components/                # UI 基础组件（shadcn/ui、AI Elements）
│   ├── styles/                    # Tailwind v4 主题变量与样式
│   └── lib/                       # 少量纯前端通用工具函数
│
├── scripts/                       # 运维、打包与集成测试脚本（按用途分三类）
│   ├── build/                     # build-macos.sh / dev-integration-server.sh / eager-graph.mjs
│   ├── certs/                     # gen-phantom-ca.sh / gen-phantom-cert.sh（自建 CA 与 Tailscale 证书）
│   └── integration/               # run-isolated-suite.mjs + 各子系统隔离端到端检查脚本
│
└── docs/                          # 统一文档中心
    ├── README.md                  # 文档总目录
    ├── architecture.md            # 本文档：完整系统架构设计
    ├── macos-build.md             # macOS 桌面端构建与连网指南
    ├── contracts/                 # Room v2 协议契约与 JSON 测试夹具
    ├── diagrams/                  # SVG 架构图
    ├── design/                    # 历史与演进设计稿
    ├── prototypes/                # 交互原型
    ├── screenshots/               # 界面截图
    └── archive/                   # 历史阶段记录归档（v0.9.0 整合清单、旧路线图等）
```

---

## 3. 全局分层架构与依赖方向

整个系统坚持**严格单向依赖、绝不反向耦合**：上层依赖下层，共享内核不依赖任何具体宿主（Tauri 或 Axum），纯协议层不依赖任何操作系统 API。

```mermaid
flowchart TB
    subgraph UI["展示层: Thin Web UI Shell (src/)"]
        App["App 协调器 (src/app/)"]
        Shell["工作区壳层 (src/shell/*)"]
        Features["15个业务视图域 (src/features/*)"]
        App --> Shell
        App --> Features
    end

    subgraph WASM["浏览器端 WASM 计算内核"]
        Ghostty["packages/ghostty-core (Ghostty VT WASM)"]
        PhantomWasm["crates/phantom-wasm + packages/phantom-wasm"]
    end

    Bridge["统一传输桥接层 (src/bridge/)"]

    subgraph Hosts["双运行宿主 (薄适配器)"]
        Server["crates/phantom-server (Axum HTTPS/WSS 网关)"]
        Desktop["src-tauri (Tauri 2 原生桌面壳)"]
        RoomD["phantom-roomd (独立协作守护进程)"]
    end

    subgraph Cores["共享 Rust 领域内核"]
        Core["crates/phantom-core (PTY/FS/Git/LSP/Net/Shell/Secrets)"]
        Room["crates/phantom-room (Room v2 协议/事件存储/授权)"]
        AI["crates/phantom-ai (Provider/安全黑名单/工具审批/Turn机)"]
        Proto["crates/phantom-protocol (零OS依赖纯协议与算法)"]
    end

    subgraph OS["宿主机操作系统与本地守护进程"]
        LocalProc["rmux / portable-pty / LSP 进程 / Git / 文件系统 / VNC(127.0.0.1)"]
        LLM["云端与本地 LLM API (OpenAI/Anthropic/Google/Ollama...)"]
    end

    Features --> Ghostty
    Features --> PhantomWasm
    Features --> Bridge
    Shell --> Bridge

    Bridge -->|"浏览器: HTTPS + WSS /ws"| Server
    Bridge -->|"桌面端: Tauri IPC + terax-pty"| Desktop

    Server --> Core
    Server --> Room
    Desktop --> Core
    RoomD --> Room

    PhantomWasm --> Proto
    Core --> LocalProc
    Core -->|"DNS 固定 + SSRF 防护"| LLM
```

---

## 4. Rust 后端 7 个 Workspace 成员详解

根 [Cargo.toml](../Cargo.toml) 统一管理全部 7 个 Rust crate，职责边界非常干净：

### 4.1 `crates/phantom-core`（共享操作系统能力内核）
桌面端和无头服务端共用这一个核心，所有直接操作本地机器的代码都在这里：

| 子模块 | 负责什么 | 关键工程约束（防踩坑） |
| --- | --- | --- |
| `pty/` | 交互式 PTY 生命周期、Shell 集成注入脚本（zsh/bash/fish/pwsh）、有界输出队列与背压流控（`pty::stream`）、OSC 777/133 Agent 状态检测（`agent_detect.rs`） | 消费信用在 Ghostty WASM 解析完字节后才归还；Windows ConPTY 创建必须持有 `SPAWN_LOCK`；退出时用进程组或 Windows Job Object 清理全部子进程 |
| `fs/` | 文件树读写（`tree`）、文件内容与 mtime 冲突检查（`file`）、原子创建/重命名/删除（`mutate`）、防覆盖 staged 原子复制（`copy` + `publish`）、目录监听（`watch`）、模糊检索与 grep（`search`/`grep`）、内存打包文件索引（`index`） | `FileIndexState` 严格限制 2 个槽位、每槽 16 MiB、最多 5 万条目、45 秒懒过期；所有写入、上传与 watcher 事件自动失效对应根目录缓存 |
| `lsp/` | 语言服务器进程宿主（`env`、`framing`、`rss`、`session`、`LspState`） | 通过 `LspEventSink` trait 解耦传输层，同时服务 Tauri 与 `phantom-server`；强制要求找到项目根标记才启动，每语言上限 4 实例，4096 MB 内存巡检，断线或退出自动进程组全杀 |
| `git/` | 状态、Diff、暂存/撤销、提交、拉取/推送、分支管理、提交图历史 | 全部命令必须通过 `WorkspaceRegistry` 授权校验，防越权访问任意目录 |
| `net/` | AI 请求和本地模型探测的 HTTP/流式代理（`ip`、`clients`、`redirect`、`stream`） | 内置 SSRF 防护与 DNS 固定（覆盖 IPv6 映射 IPv4、禁用隐式环境代理、始终封禁云 Metadata）；流式字节信用窗口 128 KiB，断线立即取消上游连接 |
| `shell/` | AI 工具调用的一次性子 Shell、持久 Agent Shell、后台长任务与环形日志缓存 | 与用户交互式 PTY 严格隔离，避免污染用户终端会话 |
| `workspace.rs` | 工作区路径授权注册表（`WorkspaceRegistry`）+ WSL 发行版桥接 | 所有 FS / Git / Shell / LSP / PTY 工作目录的统一准入闸门 |
| `secrets.rs` / `ai_sessions.rs` / `history/` / `agent.rs` / `proc/` | OS 密钥链（macOS/Windows）与 0600 原子密钥文件（Linux/无头）、AI 会话持久化与备份恢复、Shell 历史索引、外部 Coding Agent 钩子安装、跨平台进程树回收 | 密钥绝不落入浏览器 `localStorage` 或前端设置文件 |

### 4.2 `crates/phantom-server`（无头 HTTPS / WebSocket 网关）
按 6 个职责单一的子目录组织，支持单一 `config.yaml` 启动 Hub（默认内嵌 Room v2，保留 `PHANTOM_ROOM_V2_CONFIG` 覆写兼容）与热生效的 SQLite 认证凭证库：
- **`http/`**：`auth.rs`（多用户登录、Session Cookie 鉴权、工作区角色闸门 `require_workspace_role`、设备配对 `/api/room/pair` 与 `/api/room/pair-code`、设备管理、成员与邀请 `/api/users` & `/api/invites` & `/invite/{code}`）、`ws.rs`（主工作台多路复用 WebSocket + 断线清理）、`files.rs`（浏览器文件上传/下载）、`blob.rs`（剪贴板图片大包上传）、`vnc.rs`（Loopback VNC 鉴权代理）、`voice.rs`（语音 PTT 转写代理）。
- **`rpc/`**：`protocol.rs`（文本 JSON + 二进制帧协议定义），以及按领域拆分的 10 个命令分发器（`fs_commands`、`git_commands`、`lsp_commands`、`net_commands`、`shell_commands`、`history_commands`、`spaces_commands`、`agent_commands`、`ai_session_commands`）。
- **`runtime/`**：`session.rs`（单连接状态与当前登录用户名）、`pty_stream.rs`（浏览器二进制 poll/ack 桥接）、`rmux_pty.rs` 与 `rmux_queries.rs`（`rmux` 持久会话接入、托管 Agent 会话级临时 Token 自动签发/注入与退出回收、断线重连回放与只读历史读取）。
- **`agents/`**：`registry.rs`（`.phantom/agents.yaml` 加载，支持相对路径 `cwd` 默认 `.` 与 `visibility: team | private`）、`orchestrator.rs`（Agent 空闲检测与自动投递队列）、`say.rs`（命令行 `phantom-server say` 发帖工具）。
- **`room/`**：
  - `credentials.rs`：SQLite `auth.db`（WAL 模式 + Unix `0600` 权限，`users` / `invites` / `devices` / `agents` 四表，Token 仅存 SHA-256 哈希，密码采用 PBKDF2-HMAC-SHA256，内存态 10 分钟一次性配对码/注册码、托管 Agent 临时 Token、每 IP 5 次/分钟滑动窗口限流），并实现 `phantom_room::DynamicAuth`。
  - `agent_api.rs`：外部 Agent 注册与热吊销（`/api/agents/registered`、`/api/agents/registered/{id}`、`/api/agents/register-code`、`/api/agents/register`）及统一 `POST /room/post`。
  - `mcp.rs`：面向外部 Agent 的远程 MCP 端点（`POST/GET /mcp/room`，JSON-RPC 2.0 Streamable HTTP，仅接受 Bearer Agent Token，严格暴露 `room_post`、`room_history`、`room_tasks`、`room_update_task`、`room_propose_decision` 5 个受限工具）。
  - `client.rs`、`peer.rs`、`commands.rs`、`assistant.rs`、`attach.rs`、`http.rs`、`store.rs`、`page.html`：Room v1/v2 客户端接入（支持浏览器 Cookie 预认证与同源 CSWSH 校验、单张 Device Token 通吃 v1 + v2、无歧义 `@owner/name` vs `@name` 路由与热吊销踢线）、Hub/Peer Mesh 同步与轻量 `/room` 页面。
- **`templates/`**：`login.html`、`login_failed.html`。

### 4.3 `crates/phantom-room`（独立协作引擎与 `phantom-roomd`）
- 零 `phantom-core`、零 `rmux`、零 Ghostty、零 VNC 依赖。
- 独立实现 Room v2 协议协商、事件追加存储、主体凭证与作用域授权、任务与决策状态投影。
- 提供 `Service::open`（供 `phantom-server` Hub 模式默认内嵌，无需 `room-v2.json`）、`Service::from_env_with_auth`（兼容 `PHANTOM_ROOM_V2_CONFIG`）、`DynamicAuth` 动态凭证解析 trait、`Service::upgrade_authenticated`（支持浏览器 Cookie 预认证免填 Token）、实时吊销断开（`disconnect_by_auth_id` / `disconnect_principal`）以及供远程 MCP 调用的 `sync_events` / `pending_jobs` / `apply_write`。也可编译成独立进程 `phantom-roomd` 单独部署。

### 4.4 `crates/phantom-protocol` + `crates/phantom-wasm` + `packages/phantom-wasm`
- **`crates/phantom-protocol`**：零 OS 依赖（仅依赖 `serde`），原生 Rust 与 `wasm32-unknown-unknown` 编译完全一致，沉淀四块前后端共享纯算法：
  1. `wire.rs`：PTY 二进制帧头与 AI HTTP 流式数据包（`0x04`）编解码。
  2. `osc.rs`：OSC 7（工作目录 URI 提取与 Windows 盘符标准化）、OSC 52（剪贴板严格校验，拦截查询与超限载荷）、OSC 133（命令边界与退出码）、OSC 777（3 段/4 段 Agent 状态信号）纯解析器。
  3. `path.rs`：跨平台正斜杠规范化（兼容 Windows 盘符、UNC 路径）+ 敏感路径黑名单（含路径穿越与 NTFS ADS 绕过防御）。
  4. `fuzzy.rs`：低分配、大小写智能感知的路径模糊打分器。
- **`crates/phantom-wasm`**：`cdylib + rlib`，通过 `wasm-bindgen` 将 `phantom-protocol` 导出为约 160 KB 的 `phantom_wasm.wasm`。
- **`packages/phantom-wasm`（`@phantom/wasm`）**：面向前端的 TypeScript 类型封装，带动态 WASM 加载与纯 TS 兜底实现，便于前端各模块渐进替换。

### 4.5 `crates/phantom-ai`（AI 运行时纯 Rust 领域核心）
- 零 OS / 零 UI / 零异步运行时依赖，沉淀 Phantom AI 系统的权威规则：
  - `providers.rs`：13 个 BYOK 云端与本地 Provider 注册表、模型元数据、Base URL 安全校验。
  - `security.rs`：读写统一的敏感路径黑名单、危险 Shell 命令拦截、终端上下文敏感凭据脱敏（API Key、JWT、Bearer、私钥块）。
  - `tools.rs`：工具清单与严格审批门禁（只读类自动放行；写文件、改名、删除、执行命令强制审批）。
  - `turn.rs` 与 `session.rs`：确定性 `TurnMachine`（`Idle -> Running -> AwaitingApproval -> Completed/Cancelled/Error`，上限 24 步）与会话 JSON 校验。

### 4.6 `src-tauri`（极薄桌面原生外壳）
- 只做 5 件事：Tauri 窗口管理（macOS 透明标题栏 / Linux & Windows 无边框自绘控制）、原生剪贴板文件读取（`fs_clipboard_paths`）、`terax-pty` 原生二进制协议注册、桌面端 Rust 侧 Room TLS 传输桥接（`modules/room_bridge.rs`），以及把前端 `invoke()` 透传给 `phantom-core`。
- **`modules/room_bridge.rs`**：通过 `tokio-tungstenite` + `rustls` + `reqwest` 提供 8 个 Tauri 命令（`room_probe`、`room_save_trusted_ca`、`room_load_trusted_ca`、`room_pair`、`room_http_request`、`room_ws_connect`、`room_ws_send`、`room_ws_close`），推送 `phantom:room-v1-msg`、`phantom:room-v2-msg` 和 `phantom:room-status` 事件。它始终严格校验 TLS 证书链（系统根证书 + 存于 `dirs::config_dir()/phantom/trusted-cas/<host-port>.pem` 的 `0600` 逐主机受信任证书，绝不跳过验证），配对后自动把单张 Device Token 写入 OS Keychain（service `phantom-room`），使桌面端无需 `sudo` 修改系统钥匙串即可安全连接自签 HTTPS Hub，并在 `RunEvent::Exit` 时自动关闭全部连接。
- 已彻底移除桌面端自动更新（`tauri-plugin-updater` 与 `tauri-plugin-process`），避免误连上游或产生签名耦合。

---

## 5. 前端三层架构与性能守卫（`src/`）

前端采用 React 19 + TypeScript + Tailwind v4 + Vite 8，彻底告别平铺结构，按职责分为四块：

| 层次 | 目录 | 职责 |
| --- | --- | --- |
| **顶层协调器** | `src/app/` | `App.tsx`（625 行，从 1,617 行瘦身 61%）只做顶层装配，具体协调拆到 `hooks/`（`useSurfaceHandles`、`useSpacesCoordination`、`useAppFileActions`、`useAppShortcuts`、`useAppAiControls`、`useAppCloseGuard`、`useTabCloseGuards`、`useWorkspaceSwitcher`）和薄布局组件（`WorkspaceSurface`、`SidebarHost`、`AppOverlays`） |
| **统一传输桥** | `src/bridge/` | 浏览器模式下经由 `vite.config.ts` 别名接管所有 `@tauri-apps/*` 调用，统一通过 WebSocket + HTTP 与 `phantom-server` 通信；桌面端自动走原生 Tauri SDK，上层业务代码完全无感知 |
| **工作区壳层** | `src/shell/` | 8 个壳层模块：`header`、`sidebar`、`statusbar`、`tabs`（切页签不卸载组件，用 `invisible pointer-events-none` 保活终端与预览）、`spaces`、`command-palette`、`shortcuts`、`theme` |
| **业务视图域** | `src/features/` | 15 个独立业务域：`terminal`、`editor`、`explorer`、`git/`（合并 `source-control` 与 `history`）、`ai`、`room`（含统一连接组件 `HubConnectForm`、`roomTransport` / `hubApi` 浏览器与桌面双传输切换、Cookie 免密 v2 握手）、`agents`（含 `ExternalAgentsCard`、`ExternalAgentDialog` 生成远程 MCP 与 `curl` 接入片段）、`orchestration`、`desktop`、`voice`、`preview`、`markdown`、`lsp`、`workspace`、`settings`（含 `RoomGroup`、`TeamDevicesGroup` 成员/邀请/设备热管理与独立设置窗口 UI） |

### 关键性能防线（首屏预算锁死）
[src/app/eager-budget.test.ts](../src/app/eager-budget.test.ts) 在每次测试时自动追踪 `src/main.tsx` 和 `src/features/settings/main.tsx` 的静态依赖图，强制禁止以下重型包进入首屏：
- `@ai-sdk`、`ai`、`streamdown`（仅打开 AI 面板或 Markdown 预览时懒加载）
- `mermaid`（仅当 Markdown 文档实际包含 `mermaid` 代码块时才动态 `import("mermaid")`）
- `@codemirror`、`@uiw`（仅打开代码编辑器或 Diff 时懒加载）
- `@novnc`（仅打开远程桌面标签页时懒加载）

另外，`<AiComposerProvider>` 永远无条件挂载在 `App.tsx` 最外层，防止密钥异步加载完成后改变组件树根节点而导致所有终端 PTY 重建。

---

## 6. 客户端 / 服务端与多主机 Room Mesh 部署拓扑

Phantom 支持单机部署，也支持多台机器（如开发机 + Mac + 手机）通过 Tailscale 组成 **Hub + Peer Room Mesh**：

```mermaid
flowchart TB
    subgraph Clients["用户端与代理端"]
        Browser["浏览器工作台 (电脑/平板/手机)"]
        RoomClient["纯 Room 轻量客户端 (/room + client-token)"]
        TauriApp["Tauri 2 原生桌面端 (src-tauri)"]
        SayCLI["Agent 命令行 (phantom-server say)"]
    end

    subgraph HubHost["主控主机 / Room Hub"]
        subgraph PhantomServer["phantom-server (Axum + Rustls HTTPS)"]
            AuthLayer["统一鉴权与静态托管 (/login, /healthz, dist/)"]
            MainWS["工作台主通道 (WSS /ws JSON + 二进制)"]
            VncProxy["VNC 代理 (/vnc/status, WSS /ws/vnc)"]
            RoomHub["Room Hub (/room/post, /room/ws, /room/client, /room)"]
            FileAPI["文件与媒体传输 (/files, /blob)"]
            Supervisors["Agent 编排器与状态跟踪"]
        end

        Core["phantom-core (PTY/FS/Git/LSP/Shell/Net/Secrets)"]

        subgraph LocalDaemons["本机守护进程"]
            Rmux["rmux-daemon 或 portable-pty"]
            VncServer["本机 VNC (仅 127.0.0.1:5900)"]
            LspProc["语言服务器进程与工作区磁盘"]
        end
    end

    subgraph PeerHost["远端 Peer 主机 (完整或 peer-only)"]
        PeerServer["Peer phantom-server (主动外连 WSS /room/ws)"]
        PeerRmux["Peer rmux-daemon (@peer/agent)"]
        PeerSay["远端 Agent CLI (say)"]
    end

    CloudLLM["云端 / 本地 LLM API"]

    Browser -->|"HTTPS + HttpOnly Cookie"| AuthLayer
    Browser -->|"WSS /ws"| MainWS
    Browser -->|"WSS /ws/vnc"| VncProxy
    RoomClient -->|"WSS /room/client"| RoomHub
    SayCLI -->|"POST /room/post"| RoomHub
    TauriApp -.->|"原生 IPC + terax-pty"| Core

    AuthLayer --> FileAPI
    MainWS --> Core
    FileAPI --> Core
    RoomHub --> Supervisors
    Supervisors --> Rmux
    Core --> Rmux
    Core --> LspProc
    Core -->|"DNS 固定 HTTPS"| CloudLLM
    VncProxy -->|"TCP 127.0.0.1:5900"| VncServer

    PeerServer <-->|"WSS /room/ws (peer-token)"| RoomHub
    PeerServer --> PeerRmux
    PeerSay -->|"本机 POST /room/post"| PeerServer
```

### 各角色能力与权限边界

| 角色 | 接入方式 | 鉴权方式 | 能力范围 |
| --- | --- | --- | --- |
| **浏览器工作台 (`admin` / `member`)** | HTTPS + `WSS /ws` + `WSS /ws/vnc` + `WSS /room/client` | `/login` 换取 `phantom-session` HttpOnly Cookie | 完整工作站：终端、编辑器、LSP、文件树、Git、Markdown/Mermaid、AI、VNC、Room v1 + 自动连通内嵌 Room v2（`task:write`, `decision:approve`）；`admin` 额外可管理成员与邀请 |
| **浏览器协作用户 (`room-only`)** | HTTPS + `WSS /room/client` + `/api/room/*` + `/api/agents/*` | `/login` 换取 `phantom-session` Cookie（`room-only` 角色） | 仅 Room v1 + Room v2 人类权限 + 个人设备与外部 Agent 管理；访问 `/ws`、`/files`、`/blob`、`/vnc/*` 一律返回 `403 Forbidden` |
| **Tauri 桌面端 & 手机 `/room`** | Rust `room_bridge` 或手机 `/room` -> `WSS /room/client` | `POST /api/room/pair`（账号密码或 `phantom-pair://...` 配对码）签发单张 `Device Token`（桌面端存 OS Keychain） | Room v1 + Room v2 人类权限（`task:write`, `decision:approve`）+ 个人设备/Agent 管理；访问 `/ws`、`/files`、`/blob`、`/vnc/*` 一律返回 `401 Unauthorized` |
| **托管 Agent（`.phantom/agents.yaml`）** | 启动时自动注入环境变量 | 内存会话级临时 `Agent Token`（绑定 `<owner>/<name>` 与会话生命周期） | `POST /room/post`、`room:post`、`task:claim`、`task:update`、`decision:propose`；绝无 `decision:approve` 与工作区控制权，进程退出自动失效 |
| **外部 Agent（免装 `phantom-server`）** | 远程 MCP (`POST/GET /mcp/room`) 或 `POST /room/post` | UI 创建或 `/api/agents/register` 签发的 `Agent Token`（`auth.db` 存 SHA-256 哈希） | 仅限 5 个受限 MCP 工具与 Room 发言/任务进度/决策提议；绝无 `decision:approve`、PTY 或文件系统访问，吊销立即 `401` |
| **Peer 节点** | 主动外连 Hub `WSS /room/ws` | `peer-token` + Mesh CA 证书 | 托管远端 `@peer/agent`、断线重连、拉取交接附件 |

---

## 7. 网络端点与二进制线缆协议

### 7.1 `phantom-server` HTTP / WebSocket 路由表
定义于 [crates/phantom-server/src/main.rs](../crates/phantom-server/src/main.rs)：

| 端点 | 方法 / 协议 | 鉴权 | 作用 |
| --- | --- | --- | --- |
| `/healthz` | `GET` | 公开 | 存活探针（返回 `"ok"`） |
| `/login` | `GET`, `POST` | 公开 | 登录页与多用户 SQLite 密码校验，成功后下发 HttpOnly Cookie 并 `303` 跳转 `/` |
| `/invite/{code}` | `GET` | 公开 | 邀请落地页（HTML 或 JSON 状态查询） |
| `/api/invites/accept` | `POST` | 公开（每 IP 5 次/分钟限流） | 新成员凭一次性邀请码创建账号 |
| `/api/room/info` | `GET` | 公开 | Hub 探测接口（返回房间名、Peer 名、是否启用 v2、是否提供 CA） |
| `/api/room/ca.pem` | `GET` | 公开 | 下载 Hub 私有 CA 公钥证书（不含私钥） |
| `/api/room/pair` | `POST` | 公开（每 IP 5 次/分钟限流） | 账号密码或一次性 `pairCode` 换取单张 `Device Token` |
| `/api/room/pair-code` | `POST` | 仅浏览器 Session Cookie | 生成 10 分钟一次性 `phantom-pair://...` 配对码（禁止 Device Token 签发新设备码） |
| `/api/room/devices`, `/api/room/devices/{id}` | `GET`, `DELETE` | Cookie 或 Device Token | 查询与热吊销已配对设备（同步踢掉活跃 v1/v2 WS） |
| `/api/auth/me` | `GET` | Cookie 或 Device Token | 查询当前登录用户、角色与认证类型 |
| `/api/users`, `/api/users/{id}` | `GET`, `PATCH` | 仅 `admin`（Cookie 或 Device Token） | 成员列表、角色变更与禁用（保护最后一位活跃管理员，禁用立即踢线） |
| `/api/invites` | `GET`, `POST` | 仅 `admin`（Cookie 或 Device Token） | 查看与生成一次性成员邀请链接（`admin` / `member` / `room-only`） |
| `/api/agents/registered`, `/api/agents/registered/{id}` | `GET`, `POST`, `DELETE` | Cookie 或 Device Token | 外部 Agent 列表（尊重 `private` 可见性）、注册签发 Token 与即时吊销 |
| `/api/agents/register-code` | `POST` | Cookie 或 Device Token | 生成 10 分钟一次性无头 Agent 注册码 |
| `/api/agents/register` | `POST` | 公开（每 IP 5 次/分钟限流） | 无头 / CI 凭一次性注册码换取 `Agent Token` |
| `/mcp/room` | `POST`, `GET` | Bearer `Agent Token` | 远程 MCP 端点（JSON-RPC 2.0 Streamable HTTP，严格 5 个受限工具） |
| `/room/post` | `POST` | Agent / Device / 静态 Token 或 Cookie | 统一 Room 发帖与交接文件上报（支持无歧义 `@owner/name` 路由） |
| `/room` | `GET` | 静态空壳 | 轻量手机端 Room 页面（未认证不含任何业务数据） |
| `/room/client` | `WSS` | Cookie（v2 同源预认证）或首帧 Device / 静态 Token | Room v1 与内嵌 Room v2（子协议 `room.v2`）统一实时流 |
| `/room/ws` | `WSS` | `peer-token` + Mesh CA | Hub 与 Peer 之间的 Room Mesh 同步通道 |
| `/sw.js` | `GET` | 公开 | Service Worker 注销与更新脚本 |
| `/` 与 `/*` | `GET` | Session Cookie | 托管 `dist/` 静态资源与 SPA 回退 |
| `/ws` | `WSS` | Session Cookie + 非 `room-only` + 同源 Origin | 主工作台多路复用通道（JSON RPC + 二进制热路径） |
| `/files` | `GET`, `POST` | Session Cookie + 非 `room-only` | 浏览器文件树上传（独占创建防覆盖）与下载（安全 MIME/attachment 控制） |
| `/blob` | `POST` | Session Cookie + 非 `room-only` | 剪贴板图片与大媒体上传 |
| `/vnc/status`, `/ws/vnc` | `GET`, `WSS (binary)` | Session Cookie + 非 `room-only` | 本机 VNC 探测与鉴权 RFB 透明桥接 |
| `/v1/voice/*` | `GET`, `POST` | Session Cookie + 非 `room-only` | 语音 PTT 健康检查与转写接口 |

### 7.2 `/ws` 混合帧协议（文本 + 二进制）
定义于 [crates/phantom-server/src/rpc/protocol.rs](../crates/phantom-server/src/rpc/protocol.rs) 与 [crates/phantom-protocol/src/wire.rs](../crates/phantom-protocol/src/wire.rs)：

- **文本帧（Text）**：JSON RPC 请求/响应与事件推送（兼容 Tauri `invoke` 和 `Channel` 语义）。
- **二进制帧（Binary）**：避开 Base64/JSON 开销，直接跑热路径：
  - `0x01`：终端键盘输入热路径 `[0x01][u32 LE pty_id][raw bytes...]`
  - `0x02` / `0x03`：有界终端输出拉取（poll）与解析确认（ack）`[tag][u32 LE req_id][payload...]`
  - `0x04`：AI 流式 HTTP 代理数据包 `[0x04][u64 LE req_id][kind: 0=headers / 1=body / 2=end / 3=error][payload...]`

---

## 8. 五大关键运行时数据流

### 8.1 终端 I/O 与 Ghostty WASM 背压流控
核心亮点：**信用额度在浏览器 Ghostty WASM 解析完成之后才归还给 Rust 后端**，防止大量日志刷屏把浏览器内存打爆。

```mermaid
sequenceDiagram
    participant K as 浏览器键盘 / UI
    participant G as Ghostty WASM + WebGPU
    participant B as src/bridge (WSS /ws)
    participant S as phantom-core (pty::stream)
    participant P as rmux / Shell PTY

    K->>B: 二进制帧 0x01 (pty_id + 按键字节)
    B->>S: 写入 PTY stdin
    S->>P: 转发输入
    P-->>S: Shell 输出字节流 (写入有界队列)
    G->>B: 二进制帧 0x02 (poll 携带可用字节预算)
    B->>S: 拉取不超过预算的输出分片
    S-->>B: 返回输出帧
    B-->>G: 送入 GhosttyCoreRuntime 解析并触发 WebGPU/WebGL 绘制
    G->>B: 二进制帧 0x03 (解析完成 ack 归还信用)
    B->>S: 释放队列背压，允许读取下一批输出
```

### 8.2 文件树缓存、原子复制与编辑保存
1. **读与搜索**：`FileIndexState` 将扫描出的路径打包成紧凑内存块（最多 2 槽、16 MiB/槽、45 秒 TTL），前端文件树结合按需展开 + `@tanstack/react-virtual` 虚拟滚动，大仓库也能毫秒响应。
2. **原子防覆盖**：本地复制（`fs_copy`）先写入同文件系统临时暂存目录，再通过 `rename_no_replace` 原子发布；浏览器上传（HTTP `/files`）通过独占文件创建避免并发覆盖。
3. **保存冲突保护**：编辑器打开文件时记录磁盘 `mtime`，保存时校验磁盘 `mtime`；若磁盘已被外部改写，弹窗提示由用户明确决定是否覆盖，绝不静默丢代码。

### 8.3 共享 LSP 生命周期（桌面与浏览器统一）
1. 编辑器打开代码文件后，前端调用 `lsp_resolve_root`（向上找项目根标记，但绝不越过 `$HOME`）和 `lsp_detect`。
2. 命中后调用 `lsp_spawn`：桌面端经 `src-tauri/src/modules/lsp.rs`，浏览器端经 `phantom-server/src/rpc/lsp_commands.rs`，两者都落入同一个 `phantom_core::lsp::LspState`。
3. 后端在独立进程组（Unix）或 Job Object（Windows）中拉起语言服务器，通过 `LspEventSink` 把 JSON-RPC 响应推回前端；WebSocket 断开或桌面应用退出时，自动整组清理所有子进程（含 `cargo check` / proc-macro）。

### 8.4 远程桌面 VNC 鉴权代理流

```mermaid
sequenceDiagram
    participant B as 浏览器
    participant S as phantom-server
    participant V as 本机 VNC (127.0.0.1:5900)

    B->>S: GET /vnc/status (Session Cookie)
    S->>V: TCP 500ms 探测
    V-->>S: 可达 / 拒绝
    S-->>B: 返回 VncStatus JSON
    B->>B: 懒加载 @novnc/novnc
    B->>S: WSS /ws/vnc (二进制)
    S->>V: 建立本机 TCP 连接 (TCP_NODELAY)
    S-->>B: 101 Switching Protocols
    B->>S: WS 二进制 RFB 键鼠事件
    S->>V: 透传写入 TCP
    V->>S: 读取 RFB 画面更新 (32 KiB)
    S->>B: 推送 WS 二进制帧渲染
```

### 8.5 多 Agent Room 跨主机 Mesh 协作流

```mermaid
sequenceDiagram
    participant U as 浏览器或 /room 客户端
    participant H as Hub phantom-server
    participant P as Peer phantom-server
    participant A as 远端 Coding Agent

    U->>H: 发帖并提及 @peer/codex
    H->>H: 持久化到 Room 日志并实时广播
    H->>P: 通过 WSS /room/ws 转发提及
    P->>P: 查询 AgentTracker 空闲状态（忙则排队）
    P->>A: 空闲时将提示注入对应 rmux 会话
    A->>P: 完成后执行 phantom-server say 提交报告与 --ref 交接文件
    P->>H: 回传发言与 handoff 元数据
    H->>U: 广播回复与可点击的评审文件链接
```

---

## 9. 安全边界与防线清单

修改核心模块时必须守住以下 7 条红线：

1. **人类 vs Agent 与工作区权限严格隔离**：
   - 仅非 `room-only` 的浏览器 Session Cookie 可访问 `/ws`、`/files`、`/blob`、`/vnc/*` 和 `/v1/voice/*`（`room-only` 返回 `403`，Device Token 与 Agent Token 返回 `401`）。
   - Room v2 Cookie 预认证强制校验 `Origin` 与 `Host` 同源（防 CSWSH）。
   - Agent Token（含托管临时与外部注册，以及 `/mcp/room`）**永不授予** `decision:approve` / `decision.resolve`，也永不暴露 PTY、Shell 或文件系统；所有静态与动态 Token 在 `auth.db` 均只存 SHA-256 哈希，且吊销/禁用立即踢掉活跃 WS。
   - 未认证敏感端点（`/api/room/pair`、`/api/invites/accept`、`/api/agents/register`）强制实施每 IP 每分钟 5 次速率限制。
2. **桌面端双保险 TLS 不降级**：`src-tauri/src/modules/room_bridge.rs` 的自签证书信任采用用户显式核对 SHA-256 指纹 + `0600` 私有 CA 绑定 + 严格 `rustls` 握手签名校验，**绝不关闭证书验证**；探测阶段验证失败后立即中断，绝不发送凭据或应用数据。
3. **工作区路径白名单**：所有文件读写、复制、监听、Git、Shell 和 LSP 请求必须通过 `WorkspaceRegistry` 授权路径校验。
4. **AI 双向敏感路径黑名单 + 脱敏 + 审批**：
   - `.env*`、`.ssh/`、云凭据、系统密钥链、私钥等路径在**读和写双向**均拒绝（`src/features/ai/lib/security.ts`、`crates/phantom-ai/src/security.rs`、`crates/phantom-protocol/src/path.rs` 保持一致）。
   - 终端上下文读取强制校验当前标签所有权与隐私模式，最多取 300 行并做凭据正则脱敏。
   - 任何写入、改名、删除、执行命令工具必须经过用户显式审批（`needsApproval: true` / `ApprovalGate`）。
5. **AI HTTP 代理防 SSRF**：`phantom_core::net` 对所有目标 IP（含 IPv6 映射/转换 IPv4）做分类校验，请求固定已校验 DNS 解析结果，故意禁用隐式环境代理防 DNS 绕过，即使开启私网访问也永远拒绝云厂商 Metadata 地址。
6. **VNC 仅限本机回环**：`config.rs` 拒绝任何非 `127.0.0.1` / `::1` 的 VNC 目标地址，确保明文 RFB 流量绝不暴露在局域网或公网，统一复用 Phantom 的 HTTPS + Cookie 隧道。
7. **Markdown 图表渲染安全**：Mermaid 固定以 `securityLevel: "strict"` 和 `startOnLoad: false` 运行，并经过额外 SVG 清洗后才挂载到 DOM，防止恶意 Markdown 注入脚本。

---

## 10. 构建隔离、部署与演进路线

### 10.1 双产物目录隔离（关键防坑设计）
`pnpm build`（浏览器版）和 `pnpm tauri build`（桌面端）使用的 Vite 别名不同（浏览器版需要把 `@tauri-apps/*` 映射到 `src/bridge/`，桌面版使用原生 Tauri SDK）：
- **浏览器无头版**：`pnpm run build` -> 输出到 **`dist/`**（供 `phantom-server` 直接托管）。
- **桌面原生版**：`pnpm tauri build`（带 `TAURI_ENV_PLATFORM`）-> [vite.config.ts](../vite.config.ts) 自动输出到 **`dist-tauri/`**，[src-tauri/tauri.conf.json](../src-tauri/tauri.conf.json) 的 `frontendDist` 指向 `../dist-tauri`。
- 两者互不覆盖，在同一台机器上打包桌面端不会再把正在运行的 `phantom-server` 页面打坏。

### 10.2 常用构建与验收命令（`pnpm 12` + Rust Workspace）

```sh
# 1. 前端检查与浏览器版构建
pnpm lint
pnpm check-types
pnpm test
pnpm analyze:eager
pnpm run build

# 2. Rust 全工作区检查、测试与 WASM 目标编译
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo build -p phantom-wasm --target wasm32-unknown-unknown --release

# 3. 生产二进制构建
cargo build -p phantom-server -p phantom-room --release
./scripts/build/build-macos.sh   # macOS 桌面端，产物输出到 dist-mac/
```

### 10.3 Tailscale HTTPS 快速部署

```sh
# 1. 生成自建 CA 与覆盖本机 Tailscale IP 的服务器证书
./scripts/certs/gen-phantom-ca.sh "$HOME/.config/phantom"
SANS_EXTRA="IP:<你的Tailscale-IP>" ./scripts/certs/gen-phantom-cert.sh "$HOME/.config/phantom"

# 2. 写入 ~/.config/phantom/config.yaml (chmod 600)
#    bind-addr: "0.0.0.0:8099", auth: password, cert / cert-key 指向生成的 pem

# 3. 启动无头 HTTPS 服务
PHANTOM_CONFIG="$HOME/.config/phantom/config.yaml" ./target/release/phantom-server
```

### 10.4 后续演进方向
1. **前端接入 `@phantom/wasm`**：将 `src/features/terminal/` 的 OSC 解析与二进制帧解码、`src/features/explorer/` 的模糊搜索、`src/features/ai/` 的敏感路径校验逐步切换为调用 `packages/phantom-wasm`，消除前后端双份实现。
2. **AI Runtime 下沉 `phantom-ai`**：将 `src/features/ai/` 的流式工具循环与会话执行逐步接入 `crates/phantom-ai` + `phantom-server`，实现浏览器关页/换设备后 AI Agent 依然在服务端持续执行不中断。
3. **Room v2 全量切换**：在独立 `phantom-roomd` 与任务/决策流稳定后，收拢并淘汰前端 `src/features/room/` 中的 v1 历史逻辑。
