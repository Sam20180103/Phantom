# Phantom Documentation

Index of architecture guides, protocol contracts, build instructions, diagrams, design notes, prototypes, and archived records.

For project-wide engineering invariants and module boundaries, see [AGENTS.md](../AGENTS.md). For quick-start usage, see [README.md](../README.md) and [crates/phantom-server/README.md](../crates/phantom-server/README.md).

## Core Guides

- [ROOM-V2-PILOT.md](ROOM-V2-PILOT.md) - Room v2 自协作试点。接单前查看六个缺口、七张任务卡、代码范围和验收条件。
- [architecture.md](architecture.md) - 完整系统架构设计文档（分层原则、全景目录、7 个 Rust Crate 拆解、统一认证与 SQLite `auth.db`、桌面端 Rust TLS 桥接、远程 MCP、前端三层架构、安全红线与构建部署）。
- [room-and-client-setup.md](room-and-client-setup.md) - 统一认证、内嵌 Room v2、桌面端免 `sudo` TLS 信任、多人团队管理、托管 Agent 自动注册与外部 Agent（远程 MCP / HTTP）接入指南。
- [macos-build.md](macos-build.md) - Building the macOS desktop app locally and pairing with a remote Room hub using in-app Rust TLS certificate trust.

## Contracts (`contracts/`)

- [contracts/room-v2-contract.md](contracts/room-v2-contract.md) - Room v2 minimal protocol contract, authorization model, and evolution checklist.
- [contracts/room-v2-fixtures.json](contracts/room-v2-fixtures.json) - Canonical 19-case JSON fixtures for Room v2 protocol verification.

## Architecture Diagrams (`diagrams/`)

- [diagrams/topology.svg](diagrams/topology.svg) - Client/server and multi-host Room mesh topology.
- [diagrams/functional-architecture.svg](diagrams/functional-architecture.svg) - Frontend modules, transport layer, and Rust backend functional architecture.
- [diagrams/vnc-flow.svg](diagrams/vnc-flow.svg) - Authenticated loopback VNC proxy sequence flow.
- [diagrams/room-mesh-flow.svg](diagrams/room-mesh-flow.svg) - Cross-host multi-agent Room mesh sequence flow.

## Design Notes (`design/`)

- [design/PhantomV2.md](design/PhantomV2.md) - Phantom V2 architecture and implementation design.
- [design/Phantom-实施方案-v2.md](design/Phantom-实施方案-v2.md) - AR/mobile-first headless AI workstation plan v2 (supersedes `design/Phantom：下一代无头 AI 协作工作站实施方案.md`).
- [design/Phantom-任务清单.md](design/Phantom-任务清单.md) - Frontend/backend command inventory and task checklist.

## Prototypes (`prototypes/`)

- [prototypes/room-v2-prototype.html](prototypes/room-v2-prototype.html) - Interactive HTML prototype aligned with the Room v2 contract and fixture replay cases.

## Screenshots (`screenshots/`)

- [screenshots/codex.png](screenshots/codex.png) - Codex running inside a persistent server-side `rmux` session in the browser workspace.
- [screenshots/room.png](screenshots/room.png) - Shared Room timeline with `@mentions` and handoff artifacts.
- [screenshots/reattach.png](screenshots/reattach.png) - Reattaching to a detached `rmux` session from the new-tab menu.
- [screenshots/sign-in.png](screenshots/sign-in.png) - Browser workstation sign-in form.

## Archive (`archive/`)

- [archive/INTEGRATION-v0.9.0.md](archive/INTEGRATION-v0.9.0.md) - Historical Terax v0.9.0 integration ledger and verification record.
- [archive/ROOM-UPGRADE-PLAN.md](archive/ROOM-UPGRADE-PLAN.md) - Historical Room upgrade proposal and scrollback analysis.
- [archive/ROADMAP.md](archive/ROADMAP.md) - Historical upstream Terax roadmap.
