# AGENTS.md

Living architecture guide and engineering invariants for **Phantom** - read this before making changes.

## Project

**Phantom**: Self-hosted browser and desktop AI-native terminal workstation. Shared Rust (`crates/phantom-core`, `crates/phantom-room`, `crates/phantom-protocol`, `crates/phantom-ai`) core, headless Axum/WebSocket gateway (`crates/phantom-server`), Tauri 2 desktop shell (`src-tauri`), React 19 + TypeScript + Ghostty WASM terminal models with WebGPU/WebGL surfaces, and BYOK AI via Vercel AI SDK v6.

- Bundle id: `app.crynta.terax` (legacy desktop compatibility)
- Package manager: **pnpm** (`pnpm@12.31.0`, pinned via `packageManager` in `package.json`)
- Platforms: macOS, Linux, Windows, plus browser / mobile web clients
- Frontend checks: `pnpm lint`, `pnpm check-types`, `pnpm test`
- Rust checks: `cargo clippy --workspace --all-targets --locked -- -D warnings`, `cargo test --workspace --locked` (or `cargo nextest run --locked`)

## Quality bar

Production-grade or it does not ship. Every change is judged against all of these, not just "it works":

- **Correctness**: edge cases, failure modes, concurrent access. No "works for now".
- **Performance**: ultra-lightweight is the product. High-performance terminal, bounded memory. For every change ask: how much RAM it costs, whether it adds IPC round-trips or redundant requests, whether it triggers extra re-renders or wasted work, whether it pulls a heavy dependency. Unused features consume zero resources.
- **Security**: no critical security holes. Validate at every boundary (IPC, fs, network, AI tool surface). The secret-path deny-list applies on both read and write and is never bypassed.
- **UI/UX**: polished, professional, premium. Every state and detail considered.
- **Architecture**: new or changed logic lives in pure, dependency-light functions (functional core); tauri commands, server handlers, and React components stay thin (imperative shell). Keeps it testable without a later rewrite.

Verify before claiming done:

- Frontend: `pnpm lint`, `pnpm check-types`, `pnpm test`
- Rust: `cargo clippy --workspace --all-targets --locked -- -D warnings`, `cargo test --workspace --locked`

A change to a core subsystem (terminal/shell spawn, workspace auth, git, fs, IPC, Room, or AI tool surface) needs a test that locks the invariant.

## Conventions

- **Comments**: default to none, the code should explain itself. If genuinely needed, 1-2 lines on *why*, never *what*. No AI-generic filler.
- **No em-dash** anywhere: code, comments, commits, docs.
- **No emojis** anywhere.
- **Imports**: always `@/...` on the frontend, never relative across modules.
- **pnpm only**, never npm/npx/yarn.

## Architecture

### Shared Rust core and dual hosts

All OS access lives in Rust (`crates/phantom-core`, `crates/phantom-room`, `crates/phantom-server`, `src-tauri/`). The frontend never touches the filesystem, processes, or shells directly - everything goes through the bridge boundary in `src/bridge/` (WebSocket/HTTP on browsers, Tauri `invoke()` on desktop):

- `pty::pty_*` - long-lived interactive PTY sessions managed by `PtyState`, with local PTY and Phantom rmux adapters. Shared `pty::stream` owns bounded output queues and parser acknowledgments; browsers use authenticated WebSocket binary poll/ack, desktop uses the native `terax-pty` protocol. Credit is returned after Ghostty parses bytes, not merely after transport delivery.
- `fs::tree::*` (`fs_read_dir`, `list_subdirs`), `fs::file::*` (`fs_read_file`, `fs_write_file`, `fs_stat`, `fs_canonicalize`), `fs::mutate::*` (`fs_create_file`, `fs_create_dir`, `fs_rename`, `fs_delete`): file explorer + editor IO.
- `phantom_core::fs::copy::fs_copy`: shared bounded copy engine for the WebSocket and Tauri `fs_copy` command, with an authorized destination `root`, per-item `{created, failed}` results and opt-in conflict renaming. Sources are user-selected absolute OS paths, possibly outside the workspace; symbolic links are copied without following them. Each complete entry publishes from a same-filesystem staging directory using `fs::publish::rename_no_replace`; ordinary `fs_rename` shares that no-clobber primitive. Browser file uploads still use HTTP `/files`, not server-local clipboard paths, and claim names with exclusive creation to avoid concurrent overwrite. `pnpm run check:fs-copy` exercises the isolated WebSocket boundary.
- Desktop-only `fs::clipboard::fs_clipboard_paths` reads OS file clipboard entries through GTK, NSPasteboard or CF_HDROP; it is deliberately absent from the headless command dispatcher. Shared `phantom_core::fs::clipboard` validates local file URIs and path representation with bounded input. `useExplorerClipboard` gates native paste behind an active workspace scope and coalesces repeated reads; browsers keep file-event/HTTP uploads, ignore paste inside text inputs, and pin an upload batch to its original workspace. Paste and native file drop wait for a successful destination refresh/expansion, then `useCopiedSelection` selects visible created entries in tree order and scrolls to the first. Scope changes, including switching away and back, invalidate pending results.
- `fs::search::*` (`fs_search`, `fs_list_files`), `fs::grep::*` (`fs_grep`, `fs_glob`): fuzzy file finder + content search (powered by `ignore` + `grep-*` crates).
- `phantom_core::fs::index::FileIndexState`: shared packed file-list cache for search/list, keyed by canonical root, visibility and depth. Two retained slots, 16 MiB path-text budget per index, 50000 scanned entries and lazy 45-second TTL; cold walks are serialized and dirty walks never enter the cache. Tauri/WebSocket mutations, HTTP uploads, delivered watcher events and directory-watch rearming invalidate relevant roots. No additional watchers or timers; unobserved external changes and global ignore edits refresh on TTL. `pnpm run check:fs-index` verifies the isolated WebSocket/HTTP integration.
- `git::commands::*`: full source-control surface (`git_status`, `git_diff`, `git_diff_content`, `git_stage`, `git_unstage`, `git_discard`, `git_commit`, `git_fetch`, `git_pull_ff_only`, `git_push`, `git_log`, `git_show_commit`, `git_commit_files`, `git_commit_file_diff`, `git_panel_snapshot`, `git_resolve_repo`, `git_remote_url`). All gated through the workspace authorization registry.
- `shell::shell_run_command`: one-shot subshell exec used by AI tools. Distinct from PTY sessions; not the user's interactive terminal. On Windows via PowerShell (`-NoProfile -Command`), on Unix via `$SHELL -lc`. Shared helper `build_oneshot_command`.
- `shell::shell_session_*`: persistent agent shell with state across calls. `shell::shell_bg_*` (`spawn`, `logs`, `kill`, `list`): long-running background processes (dev servers etc.) with bounded ring-buffer log capture.
- `workspace::*`: `workspace_authorize` / `workspace_current_dir` (the spawn/git/AI cwd authorization registry) plus the WSL bridge (`wsl_list_distros`, `wsl_default_distro`, `wsl_home`).
- `lsp::*` (`lsp_detect`, `lsp_host_pid`, `lsp_resolve_root`, `lsp_spawn`, `lsp_send`, `lsp_kill`): language server process host in shared `crates/phantom-core/src/lsp/` (`env`, `framing`, `rss`, `session`, `LspState`), used by both hosts: `src-tauri/src/modules/lsp.rs` is a thin adapter over Tauri channels, and `crates/phantom-server/src/rpc/lsp_commands.rs` exposes the same commands over WebSocket (`lsp:message` / `lsp:exit` events) with per-connection ownership and cleanup on disconnect and shutdown. Events leave the core through the `LspEventSink` trait. Dumb JSON-RPC pipe: Content-Length framing + process lifecycle in Rust (`lsp/framing.rs`, pure + tested), protocol intelligence on the frontend. Spawn cwd gated through the workspace registry; binaries resolve via the captured login-shell env (`lsp/env.rs`, GUI apps get a bare PATH on macOS); root detection walks up to markers but never to or above `$HOME`. Servers run in their own process group on Unix and are group-killed (cargo check / proc-macro children die with the server); Windows children get a `proc::job::ProcessJob` (kill-on-close, shared with pty). All sessions killed on `RunEvent::Exit`.
- `net::*` (`ai_http_request`, `ai_http_stream`, `lm_ping`): shared AI HTTP proxy with SSRF guard; keeps provider calls and local-model pings off the webview. `phantom_core::net::ip` classifies embedded IPv4 in mapped/translated IPv6 and transition addresses, with metadata denied even under private-network opt-in. Requests pin validated DNS addresses; redirects to unclassified hostnames stop at the original 3xx. These AI clients deliberately ignore environment proxies so proxy-side DNS cannot bypass pins; explicit validated proxy support remains pending. `net::stream` owns request leases and cumulative byte credit: 128 KiB outstanding, 64 KiB packets, 256 packet boundaries, 16 active requests. Tauri uses raw binary request/channel bodies; browsers retain JSON invocation metadata and send response packets as `[0x04][u64 LE invoke req][kind][payload]` (0 headers, 1 body, 2 end, 3 error). `proxyFetch` acknowledges while its consumer buffer has room, cancels native work on abort/body cancellation, and errors established bodies on disconnect. Webview navigation/destruction and socket shutdown revoke owned requests, including while DNS/headers/credit are pending. Clients remain pooled by validated destination and opt-in policy.
- `secrets::secrets_*`: OS keychain via the `keyring` crate. Service constant `terax-ai` (legacy compatibility). Linux uses a file-based fallback gated behind `#[cfg(target_os = "linux")]`.
- `room_bridge::*` (desktop-only, `src-tauri/src/modules/room_bridge.rs`): Rust-side Room HTTP/WebSocket TLS bridge (`room_probe`, `room_save_trusted_ca`, `room_load_trusted_ca`, `room_pair`, `room_http_request`, `room_ws_connect`, `room_ws_send`, `room_ws_close`). Uses `tokio-tungstenite` + `rustls` + `reqwest` (strict verification against system roots plus mode-`0600` per-host CAs in `dirs::config_dir()/phantom/trusted-cas/<host-port>.pem`, never disabling TLS verification) so desktop clients connect to self-signed Hubs without `sudo` system keychain changes. Persists unified Device Tokens in OS Keychain under service `phantom-room` (`client-token` and `v2-token`), emits `phantom:room-v1-msg`, `phantom:room-v2-msg`, and `phantom:room-status`, and closes all sockets on `RunEvent::Exit`.
- `open_settings_window`: separate webview window for Settings (optional `tab` arg deep-links a section).
- `crates/phantom-room`: standalone Room v2 collaboration protocol, event store, authorization (`DynamicAuth` trait, `Service::open`, `Service::from_env_with_auth`, `Service::upgrade_authenticated`, live revocation via `disconnect_by_auth_id` / `disconnect_principal`, and `sync_events` / `pending_jobs` / `apply_write`), and `phantom-roomd` daemon (zero dependency on `phantom-core`, rmux, Ghostty, or VNC).
- `crates/phantom-protocol`: pure, OS-free wire and validation kernel (`serde` only; builds natively and for `wasm32-unknown-unknown`): `wire` (PTY stream frames and the `[0x04]` AI HTTP packet codec), `osc` (OSC 7/52/133/777 parsers), `path` (path normalization plus the secret-path deny-list), `fuzzy` (path-aware fuzzy scorer).
- `crates/phantom-wasm` + `packages/phantom-wasm` (`@phantom/wasm`): `wasm-bindgen` exports of `phantom-protocol` and a typed TypeScript facade with a pure-TS fallback kernel, so the frontend can adopt the shared kernel without breaking Vite builds.
- `crates/phantom-ai`: pure Rust AI runtime core (`serde` + `serde_json` only): `providers` registry and base-URL validation, `security` deny-list and secret redaction, `tools` catalog with the approval gate, `turn` state machine bounded by `MAX_AGENT_STEPS`, and `session` validation.
- `crates/phantom-server/src/`: headless gateway organized into `main.rs`, `config.rs` (single `config.yaml` with Hub-mode `room.v2` enabled by default; `PHANTOM_ROOM_V2_CONFIG` kept as optional override), `http/` (`auth`, `blob`, `files`, `vnc`, `voice`, `ws`), `rpc/` (`protocol`, `agent_commands`, `ai_session_commands`, `fs_commands`, `git_commands`, `history_commands`, `lsp_commands`, `net_commands`, `shell_commands`, `spaces_commands`), `runtime/` (`session`, `pty_stream`, `rmux_pty`, `rmux_queries`), `agents/` (`registry`, `orchestrator`, `say`), `room/` (`agent_api`, `assistant`, `attach`, `client`, `commands`, `credentials`, `http`, `mcp`, `page.html`, `peer`, `store`), and `templates/` (`login.html`, `login_failed.html`). `room/credentials.rs` owns SQLite `auth.db` (WAL, mode `0600`, tables `users`, `invites`, `devices`, `agents`; SHA-256 token hashes; PBKDF2-HMAC-SHA256 passwords; ephemeral managed-agent tokens; per-IP rate limiter) and implements `phantom_room::DynamicAuth`. `room/mcp.rs` serves remote MCP (`POST/GET /mcp/room`) with strictly 5 agent-scoped tools (`room_post`, `room_history`, `room_tasks`, `room_update_task`, `room_propose_decision`, never `decision:approve`). `room/agent_api.rs` serves `/api/agents/*` and unified `POST /room/post`. Security boundaries: `room-only` sessions get `403` and Device/Agent Tokens get `401` on `/ws`, `/files`, `/blob`, and VNC; Agent Tokens never receive `decision:approve`.
- `scripts/`: organized into `scripts/build/` (`build-macos.sh`, `dev-integration-server.sh`, `eager-graph.mjs`, `eager-graph.d.mts`), `scripts/certs/` (`gen-phantom-ca.sh`, `gen-phantom-cert.sh`), and `scripts/integration/` (`run-isolated-suite.mjs`, `check-*.mjs`, and `lib/`).

### PTY shell integration

PTY shells are bootstrapped via injected init scripts in `crates/phantom-core/src/pty/scripts/`:

- **Unix** (`zshenv.zsh`, `zprofile.zsh`, `zlogin.zsh`, `zshrc.zsh`, `bashrc.bash`) for zsh/bash, plus `init.fish` installed to `~/.config/fish/conf.d/terax.fish` for fish. Emit OSC 7 (cwd) and OSC 133 A/B/C/D (prompt boundaries + exit code) so the host can track cwd and detect command boundaries without re-parsing the prompt. Fish 4.0+ writes its own OSC 133 prompt markers; Phantom sets `fish_features=no-mark-prompt` and re-asserts its own prompt via `-C` to avoid doubling.
- **Windows** (`profile.ps1`) - passed via `pwsh -NoLogo -NoExit -ExecutionPolicy Bypass -File <path>`. Wraps the user's existing `prompt` function (after their `$PROFILE` runs) to emit OSC 7 + OSC 133 A/B/D. Shell priority: `pwsh.exe` (PS 7+) -> `powershell.exe` (PS 5.1) -> `cmd.exe` (no integration). cwd is normalized to backslashes before being passed to ConPTY (`CreateProcessW` misbehaves with forward-slash cwd).

`pty/shell_init.rs` is split into `#[cfg(unix)]` / `#[cfg(windows)]` modules - keep new platform-specific code in the right cfg arm.

ConPTY on Windows requires `SPAWN_LOCK` (Mutex) around `openpty + spawn_command` in `session.rs`. Concurrent spawns leave one of the resulting PTYs with a stalled output pipe. Don't remove the lock without verifying first-tab stability under fast tab spam.

Each ConPTY child is also assigned to a per-session **Job Object** with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` (`proc/job.rs`). When the Job HANDLE drops - clean shutdown, panic, or even SIGKILL'd process - the kernel kills every descendant of the shell (e.g. `npm run dev` spawned from inside pwsh).

`AiComposerProvider` is mounted unconditionally at the App.tsx root: a conditional wrapper would change the parent element type when keys load, remounting the entire tree (and re-spawning every PTY) the moment `getAllKeys()` resolves. Keep the unconditional wrap.

### Frontend (`src/`)

Single-window React app. Path alias `@/*` -> `src/*`. Tabs are a tagged union (`kind`: `terminal` | `editor` | `preview` | `markdown` | `ai-diff` | `git-diff` | `git-history` | `git-commit-file` | `desktop`) and **not** unmounted on switch - they're hidden via `invisible pointer-events-none` so PTYs and dev servers keep streaming in the background.

`App.tsx` wires shell and feature modules together - keep it a coordinator. App-level orchestration hooks live in `src/app/hooks/`. New features go inside the appropriate `src/features/<area>/`.

### Layered layout (`src/`)

- `src/bridge/` - the transport boundary: `client.ts` switches between browser WebSocket and Tauri IPC, with the Tauri API shims (`core`, `event`, `window`, `webview`, `store`, ...), `pty-stream.ts` and `protocol.ts`. Features never talk to a host directly.
- `src/shell/` - workspace chrome: `header`, `sidebar`, `statusbar`, `tabs`, `spaces`, `command-palette`, `shortcuts`, `theme`.
- `src/features/` - product domains: `terminal`, `editor`, `explorer`, `ai`, `room`, `agents`, `orchestration`, `desktop`, `voice`, `preview`, `markdown`, `lsp`, `workspace`, `git` (`source-control/` and `history/` behind `git/index.ts`), and `settings` (store, preferences, window opener, and the Settings window app).
- `src/app/` - `App.tsx` coordinator, `hooks/`, `components/`. `src/components/` (shadcn/ui, AI Elements), `src/styles/` and `src/lib/` (small shared helpers) stay at the top level.

### Shell modules (`src/shell/`)

- **tabs/** - `useTabs` is the source of truth for tab list + active id. `useWorkspaceCwd` derives explorer root + inherited cwd for new tabs from active tab. `basename` splits on both `/` and `\`.
- **header/** - top bar + inline search (`SearchInline` adapts to terminal vs editor via `SearchTarget`). `WindowControls` rendered when `USE_CUSTOM_WINDOW_CONTROLS` is true (Linux + Windows; macOS uses native traffic lights).
- **statusbar/** - bottom bar, `CwdBreadcrumb`, AI tools indicator.
- **shortcuts/** - keymap registry (`shortcuts.ts`) + `useGlobalShortcuts`. `metaKey || ctrlKey` for cross-platform Cmd/Ctrl.
- **sidebar/** - activity bar + collapsible side panels (explorer, source control, git history, room).
- **theme/** - custom theme engine (no `next-themes`). `ThemeProvider` + `applyTheme` write CSS variables.
- **command-palette/** - modal command palette (`CommandPalette.tsx`, `commands.ts`).
- **spaces/** - workspace spaces/projects (name, root, env, color, per-space tab persistence).

### Feature modules (`src/features/`)

Each module is self-contained, exports a thin barrel via `index.ts`, and owns its hooks under `lib/`.

- **terminal/** - `TerminalStack` binds leaves through `useGhosttyTerminalSession` and `pty-bridge`. Each live `GhosttyCoreRuntime` model owns a WASM instance; model parsing/history outlive presentation-resource release and WebGPU/WebGL surface replacement. `GhosttySemanticEventRouter` routes OSC 7/52/133, refuses command-output cwd changes and validates clipboard payloads. `GhosttyBlocks` tracks command metadata/output; selection and incremental search live against the model rather than a serialized renderer snapshot. `pnpm run check:terminal-behavior` exercises an isolated real PTY through binary poll/ack, WASM, semantic routing and command blocks, plus agent markers, Room replay and media HTTP boundaries.
- **editor/** - CodeMirror 6 stack (`EditorStack` mirrors `TerminalStack`). `extensions.ts` configures language modes; supports vim mode. Buffers live in LF space and the original EOL (`lib/eol.ts`, majority-vote detection) is restored on save; indent unit/tab size are detected per file (`lib/indent.ts`) via a per-pane compartment. Saves are conflict-checked against the disk mtime returned by `fs_read_file`/`fs_write_file` (mismatch -> warning toast with explicit Overwrite, never silent last-writer-wins); external format-on-save only applies the disk read-back if the doc is unchanged since the save snapshot. Files over 10 MB offer "Open anyway" (hard cap 50 MB, `force` arg); above 4 MB syntax highlighting and LSP stay off.
- **explorer/** - file tree with Material/Catppuccin icons (`iconResolver.ts`), fuzzy search, keyboard nav, inline rename, context actions. Backslash-aware `basename`. Multi-selection feeds batch drag/move/delete; `lib/batchPaths.ts` plans moves and removes redundant descendant operations. Confirmed replacement uses `lib/replaceMove.ts` to retain the old destination until the source move succeeds, restore it on failure, and report retained backups. Browser uploads use the selected anchor as their fallback destination. `visible` releases explorer-owned watchers and drop/upload listeners while the sidebar is collapsed; showing it reloads the retained tree once.
- **preview/** - auto-detected dev-server preview tab (status-bar pill suggests opening when a localhost URL is detected).
- **git/source-control/** - git status / stage / commit panel and diff workflow.
- **git/history/** - commit graph rail, refs, per-commit file diffs.
- **settings/** - settings store (`store.ts` via `tauri-plugin-store`), preferences hook, settings window opener, and the Settings window app (`main.tsx`, `SettingsApp.tsx`, `sections/`), including `RoomGroup` (reusing `HubConnectForm`), `TeamDevicesGroup` (paired devices, Pair Codes, admin members & invites), and `ExternalAgentsCard` (in `AgentsSection`).
- **lsp/** - opt-in language server support, zero cost until enabled. Hard cap of 4 sessions per server, no root marker -> no session. `vscode-languageserver-protocol` is aliased to a 4-enum shim in `vite.config.ts`.
- **markdown/** - markdown preview renderer (backs the `markdown` tab kind) with lazy-loaded Mermaid diagram rendering (`mermaidRuntime.ts` + `MermaidDiagram.tsx`, `securityLevel: "strict"`, SVG sanitizer, light/dark theme sync, Diagram/Source toggle, syntax-error fallback) and horizontal-scroll ASCII/text diagram blocks (`MarkdownCodeBlock.tsx`). `mermaid` is locked out of eager startup bundles by `src/app/eager-budget.test.ts`.
- **workspace/** - workspace environment switching (Local + WSL distros).
- **agents/** - agent launching, notifications, managed agent auto-registration (`.phantom/agents.yaml` relative `cwd` defaulting to `.`, `visibility: team | private`, automatic ephemeral session-scoped token injection), external zero-install agent management (`ExternalAgentsCard`, `ExternalAgentDialog`, `externalAgentApi`, `externalAgentSnippets` for Remote MCP `/mcp/room` and `POST /room/post`), and terminal coding agent detection (`pty/agent_detect.rs` on OSC sequences).
- **room/** - multi-agent collaboration timeline, roster, handoffs, Room v2 tasks/decisions, unified `HubConnectForm` (Account Login & Pair, `phantom-pair://...` Pair Code, in-app self-signed cert fingerprint trust, collapsible Advanced overrides), `roomTransport` + `hubApi` switching between browser WebSocket/fetch (same-origin Cookie auto-auth for v1 + v2) and desktop Tauri `room_bridge`, plus real username / `owner/agent` display and unambiguous `@mention` routing.
- **orchestration/** - multi-agent coordination helpers.
- **desktop/** - authenticated VNC proxy and lazy remote desktop tab (noVNC).
- **voice/** - PTT voice transcription client and UI.
- **ai/** - BYOK AI panel via Vercel AI SDK v6.

### AI subsystem (`src/features/ai/`)

BYOK. Cloud providers via `@ai-sdk/*`: **OpenAI, Anthropic, Google, xAI, Cerebras, Groq, DeepSeek, Mistral, OpenRouter**, plus **OpenAI-compatible** for any custom base URL. Local / offline providers: **LM Studio, MLX, Ollama**.

- **Key storage**: macOS/Windows use the OS keychain via `keyring`; Linux desktop and headless use shared `SecretsStore` with mode-0600 files. Service `KEYRING_SERVICE = "terax-ai"`. Frontend never persists keys to settings or `localStorage`.
- **Agent** (`lib/agent.ts`): `Experimental_Agent` with `stopWhen: stepCountIs(MAX_AGENT_STEPS)`.
- **Sessions** (`lib/sessions.ts` + `store/chatStore.ts`): persisted via `ai_session_*` commands.
- **Terminal context privacy**: `useAiLiveBridge` uses `readTerminalContext` for both active-terminal and arbitrary-leaf buffer reads, checking current tab/pane ownership and Privacy before requesting 300 lines and redacting detected secrets.
- **Tools** (`tools/tools.ts`): mutating/exec tools set `needsApproval: true`. `lib/security.ts` deny-list refuses obvious secret paths (`.env*`, `.ssh/`, credentials, keychain dirs) on **both** read and write paths. `crates/phantom-ai` (`security`, `tools`, `turn`, `providers`) is the authoritative Rust mirror of the deny-list, approval gate, turn machine and provider registry, and `phantom-protocol::path` carries the same deny-list for the WASM kernel.

### UI conventions

- **shadcn/ui** primitives in `src/components/ui/` - regenerate via `pnpm dlx shadcn add`, avoid hand-patching.
- **AI Elements** in `src/components/ai-elements/` - composition wrappers belong in `features/ai/components/`.
- **Tailwind v4** - no `tailwind.config.*`, config is in `src/styles/globals.css` via `@theme`. Use `cn()` from `@/lib/utils`.
- Path imports: always `@/...`, never relative across modules.
- Cross-platform paths: normalize separators with `.split(/[\\/]/)` rather than `.split("/")`. Canonical path form on the frontend is **forward-slash**.

### Build output isolation

- Browser headless builds (`pnpm run build`) emit to `dist/` (aliased through `src/bridge/` and served directly by `phantom-server`).
- Desktop Tauri builds (`pnpm tauri build`, when `TAURI_ENV_PLATFORM` is set) emit to `dist-tauri/` (`src-tauri/tauri.conf.json` sets `frontendDist: "../dist-tauri"`), so building the desktop app never overwrites `dist/` for a running `phantom-server`.

### Window styling & Tauri capabilities

- macOS: `titleBarStyle: Overlay` + `hiddenTitle: true` in `tauri.conf.json`.
- Linux / Windows: `decorations: false` + `transparent: true` via platform overrides; React renders custom `WindowControls`.
- `src-tauri/capabilities/` defines the allowlist for plugin APIs available to the webview. Desktop auto-updater is intentionally removed.

### Cross-platform conventions

- HOME / cache dirs: use the `dirs` crate (`dirs::home_dir()`, `dirs::cache_dir()`), never raw `$HOME` / `%USERPROFILE%`.
- Shell init scripts: gate Unix-only logic behind `#[cfg(unix)]`; Windows arm in `pty::shell_init::windows`.
- Terminal input: send `\r` (CR) for Enter, not `\n` (LF) - PowerShell on Windows requires CR.

### Known gotchas

- **React 19 strict mode** double-mounts `useEffect` in dev -> terminals spawn twice on first render. `SPAWN_LOCK` serializes this.
- **Windows PowerShell process lifecycle**: `killer.kill()` from `portable-pty` only kills the immediate child. The Job Object in `proc/job.rs` handles descendant cleanup on process death.
- **Tab `cwd` storage**: arrives from OSC 7 with forward slashes. Call sites passing `tab.cwd` to Rust fs commands on Windows must normalize separators.

## Further reading

- `docs/README.md` - Documentation index for guides, contracts, diagrams, design notes, prototypes, and archives
- `docs/architecture.md` - Phantom client/server topology, multi-host Room mesh, VNC proxy, and system functional architecture
- `docs/contracts/room-v2-contract.md` - Room v2 protocol contract and evolution checklist (paired with `docs/contracts/room-v2-fixtures.json`)
- `docs/macos-build.md` - Building Phantom desktop on macOS and connecting to a remote Room hub
- `crates/phantom-server/README.md` - Headless server configuration, HTTPS, `rmux`, and multi-host Room mesh
- `docs/archive/INTEGRATION-v0.9.0.md` - Historical Terax v0.9.0 integration ledger
- `docs/archive/ROOM-UPGRADE-PLAN.md` - Historical Room upgrade proposal
