<div align="center">
  <img src="public/logo.png" width="120" height="120" alt="Phantom" />
  <h1>Phantom</h1>
  <p><strong>Self-hosted browser &amp; desktop workspace for persistent Claude Code, Codex, and multi-agent collaboration.</strong></p>
  <p>
    <a href="LICENSE"><img src="https://img.shields.io/badge/license-Apache--2.0-blue.svg" alt="License: Apache-2.0" /></a>
    <img src="https://img.shields.io/badge/terminal-Ghostty%20WASM%20%2B%20WebGPU%2FWebGL-111827.svg" alt="Ghostty WASM + WebGPU/WebGL" />
    <img src="https://img.shields.io/badge/backend-Rust%20%2F%20Axum%20%2B%20Tauri%202-dea584.svg" alt="Rust / Axum + Tauri 2" />
    <img src="https://img.shields.io/badge/frontend-React%2019%20%2B%20TypeScript-61dafb.svg" alt="React 19 + TypeScript" />
  </p>
</div>

---

Phantom turns a remote Linux/macOS host into a fast, terminal-first AI development workspace you can open from **any browser, laptop, or phone** (or run natively as a Tauri 2 desktop app).

Close your browser, switch networks, or walk away from your desk. Your **Claude Code**, **Codex**, **Gemini CLI**, and shell sessions keep running on the server via `rmux`. When you reconnect, Phantom replays the output still retained by the server. Coordinate multiple CLI agents in a shared **Room** using `@mentions` and file handoffs.

![Codex running in a server-side rmux session opened in the Phantom browser workspace](docs/screenshots/codex.png)

## Why Phantom

- **Persistent AI CLI sessions from any browser**: Run `codex`, `claude`, `opencode`, or any TUI on your server with `pty-backend: rmux`. Reattach from another device to resume the same session.
- **Multi-agent Room collaboration**: Mention `@codex` to implement a feature and hand off the diff or report to `@claude` for review in the same shared timeline, with automatic idle-state delivery and `.phantom/handoff/` attachments.
- **Ghostty WASM + WebGPU / WebGL terminal**: Uses an adapted Ghostty VT core compiled to WebAssembly with WebGPU rendering (and WebGL fallback) plus bounded binary PTY flow control.
- **Full workspace in one tab**: Split terminals, CodeMirror 6 editor with AI edit diffs and shared LSP (both desktop and headless browser), file explorer with upload/download, Markdown preview with lazy Mermaid architecture diagram rendering, Git source control & commit graph, and web preview.
- **BYOK AI panel & desktop parity**: Connect OpenAI, Anthropic, Google, DeepSeek, OpenRouter, or local models (Ollama, LM Studio, MLX) with your own keys, or run the same codebase as a native Tauri 2 desktop app.

<div align="center">
  <img src="docs/screenshots/room.png" alt="Phantom Room showing a Codex and Claude Code handoff, a linked review file, and a draft mention" width="460" />
  <br />
  <sub><em>Shared Room: assign tasks with @mentions, track live agent status, and pass handoff artifacts between CLI agents.</em></sub>
</div>

## 60-Second Quick Start (Local)

Prerequisites: [Rust](https://rustup.rs/), Node.js 22+, and the `pnpm` version in [package.json](package.json).

```sh
git clone https://github.com/Sam20180103/Phantom.git
cd Phantom

pnpm install --frozen-lockfile
pnpm run build
cargo build --locked -p phantom-server --release
```

Start the server locally (no config file or TLS certificate required on loopback):

```sh
PHANTOM_PASSWORD="change-me" ./target/release/phantom-server
```

Open `http://localhost:8099` and sign in with the password you set.

For native desktop development, install the [Tauri platform prerequisites](https://tauri.app/start/prerequisites/) and run `pnpm tauri dev` (or `pnpm tauri build`).

## Persistent Remote Sessions (HTTPS + rmux)

To keep terminals and AI CLI sessions alive across browser reloads, network drops, and server restarts, install [rmux](crates/phantom-server/README.md#prerequisites) and enable HTTPS.

1. Generate a local TLS certificate (or reuse your existing cert / `code-server` config):

   ```sh
   scripts/certs/gen-phantom-cert.sh
   ```

2. Create `~/.config/phantom/config.yaml` (`chmod 600`):

   ```yaml
   bind-addr: "127.0.0.1:8099"
   auth: password
   username: operator
   password: "replace-with-a-long-unique-password"
   cert: /home/you/.config/phantom/cert.pem
   cert-key: /home/you/.config/phantom/key.pem
   pty-backend: rmux
   ```

3. Run `./target/release/phantom-server` from the repository root and open `https://localhost:8099` (trust the certificate on your client first).

Open the new-tab menu and choose any detached session under **Reattach** to pick up where you left off.

![Phantom shows a detached rmux session ready to reopen](docs/screenshots/reattach.png)

See [crates/phantom-server/README.md](crates/phantom-server/README.md) for environment overrides, Argon2 password hashes, reverse proxies, and multi-host mesh certificates.

## Coordinate Multiple AI Agents in Room

See the [Room upgrade proposal (中文)](docs/archive/ROOM-UPGRADE-PLAN.md) for scrollback troubleshooting and proposed delivery receipts, human review, and task tracking.

Each CLI agent runs in its own persistent `rmux` terminal. Room tracks whether each agent is idle, working, or waiting for attention, queues follow-ups while busy, and lets agents post replies or attach handoff files.

1. Declare agents in `.phantom/agents.yaml` inside your project:

   ```yaml
   agents:
     codex:
       cmd: codex
       role: Implement changes and run tests
     claude:
       cmd: claude
       role: Review changes and test coverage
   ```

2. Add a `room` block to `~/.config/phantom/config.yaml` with unique tokens (`openssl rand -hex 32`):

   ```yaml
   room:
     name: development
     peer: dev
     workspace: /home/you/project
     auto-start: true
     agent-tokens:
       codex: "replace-with-codex-token"
       claude: "replace-with-claude-token"
   ```

3. Restart `phantom-server`, open **Room** in the sidebar, and post:

   ```text
   @codex Add tests for the note search and report back.
   ```

Agents started by Phantom receive their Room credentials in the session environment and can reply or hand off to another agent directly:

```sh
phantom-server say "@claude The search tests are ready for review." --ref report.md
```

For Rooms spanning multiple machines, configure a hub and peers and address remote agents as `@peer/agent`. See the [multi-host setup guide](crates/phantom-server/README.md#across-machines).

## Repository Layout

- `src/` - React 19 frontend: `bridge/` (WebSocket / Tauri IPC boundary), `shell/` (workspace chrome), `features/` (terminal, editor, explorer, git, ai, room, lsp, settings, and more), `app/` (coordinator).
- `crates/phantom-core`, `crates/phantom-room`, `crates/phantom-server` - shared Rust core (PTY, fs, git, LSP host), Room protocol, and the headless Axum gateway.
- `crates/phantom-protocol`, `crates/phantom-wasm`, `packages/phantom-wasm` - OS-free wire/OSC/path kernel and its WebAssembly facade (`@phantom/wasm`).
- `crates/phantom-ai` - pure Rust AI providers, security deny-list, tool approval gate, and turn state machine.
- `src-tauri/` - Tauri 2 desktop shell. `scripts/` - `build/`, `certs/`, and `integration/` helpers. `docs/` - see the [documentation index](docs/README.md).

## Architecture & Documentation

- [docs/README.md](docs/README.md) - Documentation index covering architecture, contracts, build guides, diagrams, design notes, and archives.
- [docs/architecture.md](docs/architecture.md) - Current Phantom system architecture (Client/Server & multi-host Room Mesh topology, functional architecture, endpoints, VNC & Room data flows).
- [docs/contracts/room-v2-contract.md](docs/contracts/room-v2-contract.md) - Room v2 protocol contract and evolution checklist.
- [AGENTS.md](AGENTS.md) - Living architecture guide (shared Rust core, Ghostty WASM/WebGPU pipeline, PTY stream flow control, security model).
- [crates/phantom-server/README.md](crates/phantom-server/README.md) - Headless server configuration, HTTPS, `rmux`, and multi-host Room mesh.
- [docs/macos-build.md](docs/macos-build.md) - Building the macOS desktop app locally and connecting to a remote Room hub.
- [docs/archive/INTEGRATION-v0.9.0.md](docs/archive/INTEGRATION-v0.9.0.md) - Historical Terax v0.9.0 integration status and verification evidence.
- [.github/CONTRIBUTING.md](.github/CONTRIBUTING.md) - Development setup, checks, and contribution guidelines.

## Upstream & Acknowledgments

Phantom is an independently maintained fork of [Terax](https://github.com/crynta/terax-ai) (`v0.9.0`). Terax provides the foundation for the Ghostty WASM terminal, CodeMirror 6 editor, file explorer, Git interface, and BYOK AI workspace. Phantom extends that foundation with `phantom-core`, the headless Rust/Axum WebSocket gateway (`phantom-server`), persistent `rmux` remote PTYs, mobile/browser ergonomics, and Room-based multi-agent collaboration.

Thank you to [crynta](https://github.com/crynta) and the Terax contributors, as well as the [Ghostty](https://github.com/ghostty-org/ghostty), [Restty](https://github.com/wiedymi/restty), and [rmux](https://github.com/helvesec/rmux) projects.

## License

Phantom is distributed under the [Apache License 2.0](LICENSE), except where files or components identify their own licenses. See [NOTICE](NOTICE) for upstream attribution and bundled terminal component licenses.
