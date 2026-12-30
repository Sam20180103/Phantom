# phantom-ai

Pure, dependency-light Rust domain core for Phantom's BYOK AI runtime.

This crate has no OS, network, UI, or async runtime dependencies (only `serde` and `serde_json`), so its security invariants and state machines can run identically in `phantom-server`, `src-tauri`, and headless tests.

## Modules

- `providers`: Typed registry of Phantom's cloud and local BYOK providers, API key policies, default model IDs, model metadata, and base URL validation.
- `security`: Authoritative secret-path deny-list (`.env*`, `.ssh/`, AWS/GCP/kube credentials, macOS/Linux keychain paths, private keys, traversal and NTFS ADS normalization) applied uniformly to read and write paths, destructive shell command guards, and terminal context secret redaction.
- `tools`: Tool catalog, strict approval policy split (read-only tools auto-execute; mutating and shell tools require explicit approval), path and command argument validation, and single-decision approval gate.
- `turn`: Deterministic streaming turn state machine (`idle -> running -> awaiting_approval -> running -> completed/cancelled/error`), bounded `MAX_AGENT_STEPS`, and sequenced event envelopes for WebSocket and Tauri IPC streaming.
- `session`: Conversation ID and payload validation matching `phantom-core`'s atomic session storage invariants.

## Checks

```sh
cargo clippy -p phantom-ai --all-targets -- -D warnings
cargo test -p phantom-ai
```
