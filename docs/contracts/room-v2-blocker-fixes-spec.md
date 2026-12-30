# Room v2 Collaboration Blocker Fixes Spec

Versioned shared contract for the 4-node collaborative sprint (`node10/agy`, `oraclevm/agy`, `node3/agy`, `mbp32G/agy`).

Base branch: `feat/room-v2-blocker-fixes` (branched from `main` at `1cc761f4`).

## Scope (All 5 Live Collaboration Blockers)

1. **Blocker 1: Mention self-trigger & user typing-buffer collision**
   - `resolve_mentions` / `scan_mention_at` ignores `@...` inside inline backticks (`` `@node10/agy` ``) and fenced code blocks so instructional prose and code snippets never accidentally trigger PTY injections.
   - `RmuxState` tracks per-session user typing activity via `RmuxState::write`: printable/editing input (ignoring terminal escape responses `\x1b[`, `\x1b]`, `\x1bO`) marks `draft_dirty = true` and records `last_typed`. Enter (`\r` / `\n`), Ctrl-C (`\x03`), and Ctrl-U (`\x15`) clear `draft_dirty`. `deliver_room_message` waits while the user is actively typing (`draft_dirty` within 45s max hold or within 3s quiet window after last keystroke), preventing Room injections from corrupting uncommitted user prompts.

2. **Blocker 2: Serial head-of-line ref stall & on-demand handoff fetch**
   - `peer.rs` pre-caches remote handoff refs asynchronously on message arrival (non-blocking background task writing atomically via temp file + rename to `.phantom/room-cache/<peer>/<leaf>`), so a queued message's patch is on disk even if an earlier message is waiting in `deliver_to`. `localize()` reuses the cached file if present and falls back to fetching on miss.
   - Hub and Peer expose authenticated `GET /api/room/ref?peer=<peer>&file=<file>`, validating `is_plain_name(peer)`, `is_plain_name(file)`, `!file.starts_with('.')`, and `!phantom_protocol::path::is_secret_path(file)`, bounded to 2 MiB, and calling `peer::resolve_ref` (which transparently traverses Peer -> Hub -> Owner Peer).

3. **Blocker 3 & 5: Remote Peer v2 identity, identity unification, and managed agent CLI**
   - **Peer-bridged MCP (`POST /mcp/room`)**: When a paired Peer (`peer_link.current_link().is_some()`) receives `POST /mcp/room` (without `x-room-hub`) authenticated by a local ephemeral managed agent token (`agent.is_ephemeral == true`), the Peer strips any incoming `x-room-peer-proof` / `x-room-peer-agent` headers and forwards the JSON-RPC request to `{hub_url}/mcp/room` with `x-room-peer-proof: <peer_token>` and `x-room-peer-agent: <agent.name>`. Allowed methods: `initialize`, `notifications/initialized`, `tools/list`, `ping`, and the 5 MCP tools (`room_post`, `room_history`, `room_tasks`, `room_update_task`, `room_propose_decision`).
   - **Hub peer-agent verification**: Hub rejects `x-room-peer-agent` unless `state.peer_link.is_configured() == false`, `x-room-peer-proof` verifies via `credentials.verify_peer` (active, non-revoked peer with non-disabled owner), and `validate_agent_name` passes. Hub constructs canonical `VerifiedAgent` with `agent_id = "<peer_name>/<agent_name>"`, `owner = peer.owner`, `scopes = AGENT_SCOPES` (never `decision:approve`, never `task:verify`), `token_hash = peer.token_hash`.
   - **Hub `DynamicAuth` (`HubRoomAuth`)**: Wraps `CredentialsStore` + `Rooms` so `lookup_principal("<peer>/<agent>")` recognizes active paired Peer agents and Hub local managed agents (features `["task.v2", "decision.v2"]`, scopes `[Chat, Write]`, never `Approve` or `Verify`), unifying `peer/agent` across chat, roster, tasks, and MCP.
   - **`peer-only` parity**: `serve_peer_only` also mounts `POST /mcp/room` and `GET /api/room/ref`.
   - **Managed agent CLI (`phantom-server room ...`)**: Reuses `say.rs` URL/TLS/token helpers (env `PHANTOM_ROOM_TOKEN` or `PHANTOM_ROOM_TOKEN_FILE`, never CLI flag) and supports:
     - `phantom-server room tasks [--all] [--room <name>]`
     - `phantom-server room task <claim|ack|peer-stored|start|submit|artifact-verified|artifact-failed|shard-report> <task_id> [--delivery-id <id>] [--attempt <n>] [--context <text>] [--worktree <id>] [--baseline <sha>] [--changes <item>]... [--checks <item>]... [--artifacts <item>]... [--gaps <item>]... [--ref <name>] [--sha256 <hex>] [--bytes <n>] [--reason <text>] [--shard-id <id>] [--input <scope>] [--command <cmd>] [--exit-code <n>] [--summary <text>]`
     - `phantom-server room propose <task_id> --background <text> --choice <id:label:impact> [--choice ...] --recommended <id> --rationale <text> [--category <cat>] [--subject <ref>] [--no-action <text>] [--decision-id <id>] [--revision <n>]`
     - `phantom-server room history [--since <seq>] [--limit <n>] [--room <name>]`
     - `phantom-server room fetch <peer>:<file> [--out <path>]`

4. **Blocker 4: `scripts/integration/room-preflight.mjs` usability & Linux accuracy**
   - Print concise usage hint to `stderr` on `--help` or invalid argument count while keeping `stdout` strict JSON (`disposition: "retain", risks: ["evidence_unavailable"]`, exit 2).
   - Resolve `branch` safely across local branches (`feat/x` -> `refs/heads/feat/x`), remote tracking refs (`origin/feat/x` -> `refs/remotes/origin/feat/x`), and explicit `refs/heads/...` / `refs/remotes/...` without allowing arbitrary rev expressions.
   - Classify standard build/dependency ignored paths (`node_modules/`, `dist/`, `target/`, `.vite/`, `.turbo/`) into `ignoredBuildArtifacts` (non-blocking) while still flagging unexpected ignored paths (e.g. `.env`, dumps) as blocking `ignored` risk.
   - Fix Linux `processRisk(root)`: skip `process.pid` so running preflight inside a worktree does not self-flag `process_in_use`; ignore known non-dumpable same-UID agent daemons (`ssh-agent`, `gpg-agent`, `keyboxd`, `scdaemon`, `polkit-agent-he`, `gnome-keyring-d`) when `/proc/<pid>/comm` identifies them and `EACCES`/`EPERM` occurs, while still reporting `process_visibility_unknown` for unknown unreadable processes.
   - Support optional `PHANTOM_AGENT_QUOTA` / `PHANTOM_AGENT_STATE` (validated allowlist) in `resources`, defaulting to `"unknown"`.
   - Register `docs/contracts/room-v2-blocker-fixes-spec.md` in `contexts` mapped to `["02", "05", "06"]`.

## Zero-Conflict File Ownership

- **`node10/agy`**:
  - `docs/contracts/room-v2-blocker-fixes-spec.md`
  - `crates/phantom-server/src/room/credentials.rs`
  - `crates/phantom-server/src/room/mcp.rs`
  - `crates/phantom-server/src/room/http.rs`
  - `crates/phantom-server/src/main.rs`
  - `crates/phantom-server/src/agents/mod.rs`
  - `crates/phantom-server/tests/room_v2.rs`
- **`oraclevm/agy`**:
  - `scripts/integration/room-preflight.mjs`
  - `scripts/integration/check-room-preflight.mjs`
- **`node3/agy`**:
  - `crates/phantom-server/src/agents/say.rs`
  - `crates/phantom-server/src/agents/room_cli.rs`
- **`mbp32G/agy`**:
  - `crates/phantom-server/src/room/mod.rs`
  - `crates/phantom-server/src/room/peer.rs`
  - `crates/phantom-server/src/runtime/rmux_pty.rs`

## Security Invariants (Non-Negotiable)

- Agents (local, registered, or Peer-bridged) NEVER receive `decision:approve` or `task:verify`.
- Hub rejects `x-room-peer-agent` unless accompanied by a valid, non-revoked `x-room-peer-proof` peer token.
- `GET /api/room/ref` only serves plain handoff filenames passing `is_plain_name` and `!is_secret_path`, never arbitrary filesystem paths.
- `phantom-server room` never accepts bearer tokens via CLI flags.
