# Phantom for macOS - build and connect

You are holding a build script, not a binary. A macOS `.app` links against
WebKit and is stamped by `codesign`, both of which live in the macOS SDK, so it
cannot be cross-compiled from the Linux box that runs `phantom-server`. Ten
minutes on the Mac and you have the same bundle CI would produce, minus Apple
notarization.

Everything below runs on the **Mac** unless a step says *on the hub*.

Hub for reference: `https://100.64.0.10:8099` (over Tailscale).

---

## 1. Prerequisites

```sh
xcode-select --install                  # clang, the SDK, codesign, hdiutil
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
brew install node@22 pnpm               # or any Node >= 22; corepack works too
```

Reopen the terminal afterwards so `cargo` is on `PATH`.

## 2. Get the source

The Mac needs the repo - the build compiles the Rust side from it.

```sh
git clone <your remote> Phantom && cd Phantom
```

If the remote is not reachable from the Mac, copy the tree over the tailnet
instead, skipping the build caches:

```sh
rsync -a --exclude node_modules --exclude target --exclude dist --exclude dist-tauri \
  sam@100.64.0.10:/opt/projects/lab/Phantom/ ~/Phantom/
```

## 3. Build

```sh
./scripts/build/build-macos.sh
```

It checks the toolchain, installs the frontend dependencies, and runs
`pnpm tauri build` (outputting the frontend bundle into `dist-tauri/` so any
running `phantom-server` serving `dist/` is untouched). **The first run takes
10-20 minutes** as it compiles the Rust dependency tree. Later runs take a
couple of minutes.

The bundle lands in `dist-mac/`:

- `Phantom.app` - drag to `/Applications`
- `Phantom_<version>_aarch64.dmg` - for handing to another Mac

```sh
cp -R dist-mac/Phantom.app /Applications/
open /Applications/Phantom.app
```

The build is ad-hoc signed, which macOS accepts on the machine that produced
it. If you copy the `.dmg` to a *different* Mac, Gatekeeper quarantines it and
you clear that with `xattr -dr com.apple.quarantine /Applications/Phantom.app`.

---

## 4. Connect to the Hub (Unified Pairing & In-App Rust TLS)

You no longer need to edit `config.yaml` for manual `client-tokens`, restart the
server, or run `sudo security add-trusted-cert` to edit the macOS System
Keychain.

The desktop app handles Room HTTP and WebSocket connections in Rust
(`src-tauri/src/modules/room_bridge.rs`, using `tokio-tungstenite` + `rustls` +
`reqwest`) with strict TLS verification against system roots plus per-host
trusted certificates stored privately by Phantom.

Open the **Room** tab in the sidebar (which embeds the connection form when
disconnected) or go to **Settings -> General -> Room**:

### Option A: Login & Pair (default)

1. Enter the Hub address (`https://100.64.0.10:8099`), your Hub **username**,
   **password**, and a **device name** (defaults to your Mac hostname).
2. Click **Sign in & connect**.
3. If the Hub uses a self-signed or private-CA certificate, Phantom probes the
   server (`room_probe`) and displays the certificate's **SHA-256 fingerprint**,
   **Subject**, and **Issuer**:
   - Click **Trust this server certificate and connect** (recommended): Phantom
     saves the certificate to
     `~/Library/Application Support/phantom/trusted-cas/<host-port>.pem`
     (mode `0600`) without touching the macOS System Keychain or asking for
     `sudo`.
   - Or click **Import ca.pem file** if your team distributes a shared `ca.pem`.
4. Phantom calls `POST /api/room/pair`, receives a single **Device Token**
   covering both Room v1 and embedded Room v2 (and **never** PTY or filesystem
   access), and saves it to the macOS Keychain under service `phantom-room`.

### Option B: One-Click Pair Code (`phantom-pair://...`)

1. In a signed-in browser on the Hub, open **Settings -> General -> Team &
   Devices** (or the Room card) and click **Generate Pair Code**
   (`POST /api/room/pair-code`, valid for 10 minutes, single-use).
2. In the macOS app, switch the Room form to **Pair Code**, paste the
   `phantom-pair://...` string, verify the certificate fingerprint if prompted,
   and connect.

> **Optional (for browsers only):** If you also open `https://100.64.0.10:8099`
> in Safari or Chrome on this Mac and want to remove the browser certificate
> warning, you may optionally trust `ca.pem` in the macOS System Keychain:
> ```sh
> scp sam@100.64.0.10:~/.config/phantom/ca.pem ~/Downloads/phantom-ca.pem
> sudo security add-trusted-cert -d -r trustRoot \
>   -k /Library/Keychains/System.keychain ~/Downloads/phantom-ca.pem
> ```
> Copy `ca.pem` only, never `ca-key.pem`. The desktop app itself does not need
> this step.

## 5. Check it works

Open the **Room** tab in the sidebar. You should see:
- Your real Hub username on messages you send.
- The `v2 connected` indicator when embedded Room v2 is active on the Hub.
- The live roster of managed and registered external agents (for example
  `sam/claude`, `sam/codex`).

Post `@claude hello from the mac` (or `@sam/claude hello from the mac` when
multiple teammates run `claude`). Managed agents launched by `phantom-server`
automatically receive ephemeral session-scoped tokens (`PHANTOM_ROOM_TOKEN`,
`PHANTOM_ROOM_URL`, `PHANTOM_AGENT_ID`, and `PHANTOM_ROOM_CA`), so no manual
`agent-tokens` setup is required.

To revoke this Mac's access later, click **Disconnect & revoke device** in
**Settings -> General -> Room**, or revoke it from **Settings -> General -> Team
& Devices** on any signed-in client.

---

## When it does not work

**Certificate prompt repeats or fingerprint mismatch.** The Hub certificate was
reissued or changed. Inspect the SHA-256 fingerprint against the Hub's
`cert.pem` / `ca.pem` before trusting the new certificate.

**`401` / invalid credentials when pairing.** Verify your Hub username and
password (or generate a fresh 10-minute `phantom-pair://...` code). Note that
`POST /api/room/pair` is rate-limited to 5 attempts per minute per IP (`429`).

**Nothing reachable at all (`unreachable`).** Check the tailnet:
`tailscale status`. If the Hub binds a Tailscale IP, it is intentionally
unreachable from the LAN.

**The build fails on `pnpm install`.** The lockfile is pinned; run
`corepack enable` and retry so `pnpm` matches `packageManager` in
`package.json`.

**You need legacy standalone `phantom-roomd` or static tokens.** Expand the
**Advanced** section inside the Room connection form to enter an explicit v1
token or standalone v2 URL/token.
