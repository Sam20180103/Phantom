# Room UI Polish & Collaboration Spec

Versioned shared context for `node10/agy` and `oraclevm/agy` (`node13`).

## Goals (6 UI/UX Improvements)

1. **Fuse online roster and telemetry (single source of truth)**
   - Remove the duplicate telemetry block from `RoomV2TaskList.tsx`.
   - Display real quota badges (only when known and non-stale, e.g. `85%`, `low`, `quota 0%`) inline on `RoomPanel.tsx` top roster pills, with full `source`, `observed_at`, and `reset_at` in tooltip. Never show noisy `/unknown` suffixes.
   - Collapse offline agents into a subtle `+N offline` toggle at the end of the top roster row.
   - Refresh both roster and telemetry when `Refresh` is clicked or Room v2 connects.
2. **Hide chat composer on Tasks and Decisions tabs**
   - Render the bottom chat input bar (`File`, `+`, textarea, `Send`) only when `activeTab === "chat"` (or when Room v2 is unavailable).
3. **Clear form labels and safe defaults**
   - Every input in `+ New Task` and `+ New Decision` has an explicit visible `<label>` above it so prefilled values never hide what the field means.
   - `+ New Task` uses `pickDefaultAssignee` (never blindly prefilling a v1-only terminal when a v2 principal exists; defaults empty if uncertain) and offers current human principal in Verifier suggestions.
   - `+ New Decision` uses a single-column stacked layout suited for narrow sidebars.
4. **Task status filters, default-collapsed task cards, and readable checks**
   - `RoomV2TaskList` provides `Active / All / Done` filter buttons (defaulting to `Active` when active tasks exist, else `All`).
   - **All tasks** render as compact expandable summary cards by default (task ID, truncated goal, stage badge, plus compact warning dot/pill if paused, blocked, or `unknown` delivery) to save vertical space in narrow sidebars; clicking a card header toggles full details, metadata, verification controls, and delivery evidence.
   - Jumping to a task from Chat (`focusedTaskId`) automatically expands that task card.
   - Structured `submission.checks` objects render via `formatCheckEntry` (e.g. `cargo test (exit 0, 171 passed)`) instead of raw JSON strings.
5. **Compact task cards without narrow-column truncation**
   - Collapse `Set Verifier` / `Change verifier` behind a compact toggle button (`Assign verifier` / `Change verifier`) that reveals the inline input on click.
   - Shorten `delivery_id` via `shortenDeliveryId` (8-char prefix with full ID tooltip) and keep delivery rows compact.
6. **Unified tab counters and refined visual hierarchy**
   - `Tasks` tab surfaces active count vs total count clearly; `Decisions` tab highlights pending count and indicates archived total when pending is 0.

## File Ownership (Zero Conflict Split)

- **`node10/agy`**:
  - `src/features/room/lib/roomV2.ts` & `src/features/room/lib/roomV2.test.ts` (exports `formatCheckEntry`, `shortenDeliveryId`, `pickDefaultAssignee`, `formatTelemetryBadge`)
  - `src/features/room/index.ts`
  - `src/features/room/RoomPanel.tsx`
  - `src/features/room/components/RoomV2DecisionCenter.tsx` & `src/features/room/components/RoomV2DecisionCenter.test.tsx`
- **`oraclevm/agy` (`node13`)**:
  - `src/features/room/components/RoomV2TaskList.tsx`
  - `src/features/room/components/RoomV2TaskList.test.tsx`

## Acceptance Criteria

- `pnpm lint`, `pnpm check-types`, `pnpm test`, and `pnpm run build` pass with zero errors.
- `node scripts/integration/check-room-preflight.mjs` passes; `node scripts/integration/room-preflight.mjs` detects changes to this spec file cleanly.
- All existing RV2-01..06 security guards (no self-verify, device/proxy read-only, unknown delivery lock, input preservation on error, double-click guards) remain intact.
