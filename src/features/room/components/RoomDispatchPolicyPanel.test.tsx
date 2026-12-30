import { RoomDispatchPolicyPanel } from "@/features/room/components/RoomDispatchPolicyPanel";
import type { DispatchPolicyState } from "@/features/room/lib/dispatchPolicyApi";
import type { TaskView } from "@/features/room/lib/roomV2";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";

const NOW_MS = Date.UTC(2026, 11, 30, 12, 0, 0);

const samplePolicy: DispatchPolicyState = {
  project_id: "phantom-v21",
  grant_revision: "grant-rev-001",
  mode: "batch",
  expires_at_ms: NOW_MS + 2 * 3_600_000,
  revoked: false,
  coordinator: "admin/codex-pilot",
  tasks: [
    {
      task_id: "RV21-POLICY",
      goal: "Pure Rust policy module",
      assignee: "oraclevm/agy",
      scope: ["crates/phantom-room/src/policy.rs"],
      acceptance: ["Unknown policy defaults to deny"],
      reason: "Rust specialist on oraclevm",
      status: "dispatched",
      stage: "in_review",
      delivery: "acked",
    },
    {
      task_id: "RV21-UI",
      goal: "Room settings collaboration policy UI",
      assignee: "node10/agy",
      scope: ["src/features/room", "src/features/settings"],
      acceptance: ["Supports manual, batch, automatic modes"],
      reason: "Frontend owner with clean worktree",
      status: "pending",
      stage: null,
      delivery: null,
    },
  ],
};

const roomTaskMap: Record<string, TaskView> = {
  "RV21-POLICY": {
    task_id: "RV21-POLICY",
    version: 5,
    workspace_id: "/opt/projects/phantomv1.5",
    creator: "admin/codex-pilot",
    goal: "Pure Rust policy module",
    assignee: "oraclevm/agy",
    verifier: "admin",
    participants: ["oraclevm/agy"],
    scope: ["crates/phantom-room/src/policy.rs"],
    forbidden: [],
    depends_on: [],
    acceptance: ["Unknown policy defaults to deny"],
    stage: "in_review",
    linked_messages: [],
    submission: {
      submitted_by: "oraclevm/agy",
      submitted_at: "2026-12-30T11:55:00Z",
      changes: ["policy.rs"],
      artifacts: [],
      checks: ["cargo test"],
      gaps: [],
    },
    blocked_by_decisions: [],
    artifacts: [],
    deliveries: [
      {
        delivery_id: "deliv-policy-1",
        attempt: 1,
        recipient: "oraclevm/agy",
        state: "acked",
        events: ["registered", "peer_stored", "acked"],
        retry_count: 0,
        last_at: "2026-12-30T11:45:00Z",
      },
    ],
    last_at: "2026-12-30T11:55:00Z",
  },
};

describe("RoomDispatchPolicyPanel UI", () => {
  it("renders disabled unauthorized state without faking authorization or policy data", () => {
    const html = renderToStaticMarkup(
      <RoomDispatchPolicyPanel
        authorized={false}
        unauthorizedReason="Admin role required (signed in as member)."
        initialPolicy={samplePolicy}
        skipInitialFetch
        nowMs={NOW_MS}
      />,
    );

    expect(html).toContain("Unauthorized");
    expect(html).toContain("Admin role required (signed in as member).");
    expect(html).toContain('aria-disabled="true"');
    expect(html).not.toContain("RV21-UI");
    expect(html).not.toContain("Active Grant");
    expect(html).toMatch(/<button[^>]*disabled=""[^>]*>Revoke grant<\/button>/);
  });

  it("renders batch mode with project, assignee, reason, independent 4-stage statuses, and pending-only checkboxes", () => {
    const html = renderToStaticMarkup(
      <RoomDispatchPolicyPanel
        authorized
        initialPolicy={samplePolicy}
        skipInitialFetch
        roomTasks={roomTaskMap}
        nowMs={NOW_MS}
      />,
    );

    expect(html).toContain("Active Grant");
    expect(html).toContain("phantom-v21");
    expect(html).toContain("rev grant-rev-001");
    expect(html).toContain("admin/codex-pilot");
    expect(html).toContain("2h left");
    expect(html).toContain("Switching mode does not grant new permissions.");
    expect(html).toContain("Approved Cards (2/5)");
    expect(html).toContain("oraclevm/agy");
    expect(html).toContain("Rust specialist on oraclevm");
    expect(html).toContain("node10/agy");
    expect(html).toContain("Frontend owner with clean worktree");
    expect(html).toContain("Confirm selected (0)");
    expect(html).toContain('aria-label="Select RV21-UI for batch confirm"');
    expect(html).toMatch(
      /<input[^>]*aria-label="Select RV21-POLICY for batch confirm"[^>]*disabled=""/,
    );

    // 4 independent statuses visible and responsive for narrow screens
    expect(html).toContain("grid-cols-2");
    expect(html).toContain(">Created<");
    expect(html).toContain(">Delivery<");
    expect(html).toContain(">Claimed<");
    expect(html).toContain(">Verified<");
    expect(html).toContain(">Acked<");
    expect(html).toContain(">Submitted<");
    expect(html).toContain(">In review<");
    expect(html).toContain(">Not sent<");
    expect(html).toContain(">Unclaimed<");
  });

  it("renders automatic mode summary without requiring chat review and keeps Revoke enabled", () => {
    const html = renderToStaticMarkup(
      <RoomDispatchPolicyPanel
        authorized
        initialPolicy={{ ...samplePolicy, mode: "automatic" }}
        skipInitialFetch
        roomTasks={roomTaskMap}
        nowMs={NOW_MS}
      />,
    );

    expect(html).toContain("Automatic mode active:");
    expect(html).toContain("without checking chat history");
    expect(html).toContain("Created: 1/2");
    expect(html).toContain("Delivery acked: 1/2");
    expect(html).toContain("Claimed: 1/2");
    expect(html).toContain("Verified: 0/2");
    expect(html).not.toContain("Confirm selected");
    expect(html).not.toMatch(
      /<button[^>]*disabled=""[^>]*>Revoke grant<\/button>/,
    );
  });

  it("renders manual mode guidance with optional bridge to Room v2 task form", () => {
    const html = renderToStaticMarkup(
      <RoomDispatchPolicyPanel
        authorized
        initialPolicy={{ ...samplePolicy, mode: "manual" }}
        skipInitialFetch
        onOpenManualTaskForm={vi.fn()}
        nowMs={NOW_MS}
      />,
    );

    expect(html).toContain("Manual mode active:");
    expect(html).toContain("Open Room v2 Task Form");
    expect(html).not.toContain("Confirm selected");
  });

  it("offers workspace defaults without showing a revoked grant or batch actions", () => {
    const html = renderToStaticMarkup(
      <RoomDispatchPolicyPanel
        authorized
        initialPolicy={{
          ...samplePolicy,
          configured: false,
          project_id: "demo-project",
          coordinator: "",
          expires_at_ms: null,
          tasks: [],
        }}
        skipInitialFetch
      />,
    );
    expect(html).toContain("demo-project");
    expect(html).toContain("No grant");
    expect(html).toContain("Default Dispatch Mode");
    expect(html).not.toMatch(
      /Revoked|Revoke grant|Confirm selected|Active grant|disabled=""/,
    );
  });

  it("shows expired and revoked grant states clearly and disables confirm/revoke even in automatic mode", () => {
    const expiredHtml = renderToStaticMarkup(
      <RoomDispatchPolicyPanel
        authorized
        initialPolicy={{
          ...samplePolicy,
          mode: "automatic",
          expires_at_ms: NOW_MS - 300_000,
        }}
        skipInitialFetch
        nowMs={NOW_MS}
      />,
    );
    expect(expiredHtml).toContain("Expired 5m ago");
    expect(expiredHtml).toContain("temporary grant is inactive");
    expect(expiredHtml).toMatch(
      /<button[^>]*disabled=""[^>]*>Expired<\/button>/,
    );

    const revokedHtml = renderToStaticMarkup(
      <RoomDispatchPolicyPanel
        authorized
        initialPolicy={{
          ...samplePolicy,
          mode: "batch",
          revoked: true,
        }}
        skipInitialFetch
        nowMs={NOW_MS}
      />,
    );
    expect(revokedHtml).toContain("Grant revoked.");
    expect(revokedHtml).toMatch(
      /<button[^>]*disabled=""[^>]*>Revoked<\/button>/,
    );
    expect(revokedHtml).toMatch(
      /<button[^>]*disabled=""[^>]*>Confirm selected \(0\)<\/button>/,
    );
  });

  it("derives independent 4-stage badges from policy task stage and delivery even without Room v2 WS projection", () => {
    const html = renderToStaticMarkup(
      <RoomDispatchPolicyPanel
        authorized
        initialPolicy={samplePolicy}
        skipInitialFetch
        nowMs={NOW_MS}
      />,
    );

    expect(html).toContain("rev grant-rev-001");
    expect(html).toContain(">Created<");
    expect(html).toContain(">Acked<");
    expect(html).toContain(">Submitted<");
    expect(html).toContain(">In review<");
  });

  it("renders project-level policy immediately active without No grant in Automatic, Batch Confirm, and Manual modes", () => {
    const projectBase: DispatchPolicyState = {
      configured: true,
      grant_type: "project",
      project_id: "/opt/projects/demo-project",
      grant_revision: "proj:3:automatic",
      mode: "automatic",
      stored_mode: "automatic",
      effective_mode: "automatic",
      restricted_by_repo: false,
      expires_at_ms: null,
      revoked: false,
      coordinator: "",
      coordinators: ["admin/codex", "admin/agy"],
      tasks: [
        {
          task_id: "T-AUTO-1",
          goal: "Build employee profile endpoint",
          assignee: "oraclevm/agy2",
          scope: ["backend/profile"],
          acceptance: ["go test passes"],
          reason: "Backend owner on oraclevm",
          status: "dispatched",
          stage: "in_progress",
          delivery: "acked",
        },
      ],
      recent_audit: [
        {
          id: 1,
          actor: "admin",
          action: "policy.mode_changed",
          task_id: null,
          detail: { from: "manual", to: "automatic" },
          created_at: NOW_MS,
        },
      ],
    };

    const autoHtml = renderToStaticMarkup(
      <RoomDispatchPolicyPanel
        authorized
        initialPolicy={projectBase}
        skipInitialFetch
        nowMs={NOW_MS}
      />,
    );
    expect(autoHtml).toContain("Automatic Active");
    expect(autoHtml).toContain("Stop (Manual)");
    expect(autoHtml).toContain("Any admin agent");
    expect(autoHtml).toContain("Recent dispatch audit (1)");
    expect(autoHtml).not.toContain("No grant");

    const batchHtml = renderToStaticMarkup(
      <RoomDispatchPolicyPanel
        authorized
        initialPolicy={{
          ...projectBase,
          mode: "batch",
          tasks: [
            {
              ...projectBase.tasks[0],
              task_id: "T-STAGE-1",
              status: "pending",
              stage: null,
              delivery: null,
            },
          ],
        }}
        skipInitialFetch
        nowMs={NOW_MS}
      />,
    );
    expect(batchHtml).toContain("Batch Confirm");
    expect(batchHtml).toContain("Discard (0)");
    expect(batchHtml).toContain("Confirm selected (0)");
    expect(batchHtml).not.toContain("No grant");

    const manualHtml = renderToStaticMarkup(
      <RoomDispatchPolicyPanel
        authorized
        initialPolicy={{
          ...projectBase,
          mode: "manual",
          tasks: [],
        }}
        skipInitialFetch
        nowMs={NOW_MS}
      />,
    );
    expect(manualHtml).toContain(">Manual<");
    expect(manualHtml).toContain("Stopped (Manual)");
    expect(manualHtml).not.toContain("No grant");
  });

  it("renders explicit error alert and Retry button when Hub fetch fails", () => {
    const html = renderToStaticMarkup(
      <RoomDispatchPolicyPanel
        authorized
        initialPolicy={null}
        initialError="Dispatch policy endpoint is not enabled on this Hub. (HTTP 404)"
        skipInitialFetch
        nowMs={NOW_MS}
      />,
    );

    expect(html).toContain('role="alert"');
    expect(html).toContain("HTTP 404");
    expect(html).toContain(">Retry<");
    expect(html).not.toContain("Active Grant");
  });
});
