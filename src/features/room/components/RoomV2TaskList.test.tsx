import {
  buildVerifierSuggestions,
  filterTasksByStatus,
  isTaskCardExpanded,
  RoomV2TaskList,
  resolveTaskFilter,
  taskDraftFromMessage,
} from "@/features/room/components/RoomV2TaskList";
import type { PrincipalV2, TaskView } from "@/features/room/lib/roomV2";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";

const baseTask: TaskView = {
  task_id: "RV2-03",
  version: 4,
  workspace_id: "phantom",
  creator: "admin",
  goal: "Independent verification UI",
  assignee: "node10/agy",
  verifier: "qa",
  participants: ["node10/agy"],
  scope: ["src/features/room/"],
  forbidden: [],
  depends_on: [],
  acceptance: ["tests pass"],
  stage: "in_review",
  linked_messages: [],
  submission: {
    submitted_by: "node10/agy",
    submitted_at: "2026-12-29T01:20:00Z",
    commit: "1234567890abcdef",
    changes: ["RoomV2TaskList.tsx", "roomV2.ts"],
    artifacts: ["verify-report.md"],
    checks: ["vitest 50/50", "tsc 0 errors"],
    gaps: ["manual browser check pending"],
  },
  blocked_by_decisions: [],
  artifacts: [],
  deliveries: [],
  last_at: "2026-12-29T01:20:00Z",
};

describe("RoomV2TaskList RV2-03 UI", () => {
  it("collapses all task cards by default with compact summary and warning pills, and auto-expands focusedTaskId", () => {
    const qa: PrincipalV2 = {
      principal_id: "qa",
      kind: "agent",
      scopes: ["chat", "task:verify"],
    };
    const warnedActiveTask: TaskView = {
      ...baseTask,
      task_id: "RV2-WARN",
      goal: "Handle context change and unknown delivery",
      stage: "in_progress",
      paused: true,
      pause_reason: "Spec bumped",
      blocked_by_decisions: ["DEC-1"],
      deliveries: [
        {
          delivery_id: "20238efc1539e68cbcfa8c800b1b2c91",
          attempt: 1,
          recipient: "oraclevm/agy",
          state: "unknown",
          events: ["registered", "unknown"],
          retry_count: 0,
          last_at: "2026-12-29T06:00:00Z",
        },
      ],
    };

    const collapsedHtml = renderToStaticMarkup(
      <RoomV2TaskList
        roomId="main"
        workspaceId="phantom"
        tasks={[baseTask, warnedActiveTask]}
        principal={qa}
        assignees={["node10/agy", "qa"]}
        onDispatch={vi.fn(async () => null)}
      />,
    );

    expect(collapsedHtml).toContain('aria-expanded="false"');
    expect(collapsedHtml).toContain("RV2-03");
    expect(collapsedHtml).toContain("RV2-WARN");
    expect(collapsedHtml).toContain("in_review");
    expect(collapsedHtml).toContain("in_progress");
    expect(collapsedHtml).toContain(">paused<");
    expect(collapsedHtml).toContain(">blocked (1)<");
    expect(collapsedHtml).toContain(">unknown<");
    expect(collapsedHtml).not.toContain("Delivery Evidence");
    expect(collapsedHtml).not.toContain("Independent Verification");

    expect(isTaskCardExpanded(baseTask, {}, null)).toBe(false);
    expect(
      isTaskCardExpanded(baseTask, { [baseTask.task_id]: true }, null),
    ).toBe(true);
    expect(isTaskCardExpanded(baseTask, {}, baseTask.task_id)).toBe(true);
    expect(
      isTaskCardExpanded(
        baseTask,
        { [baseTask.task_id]: false },
        baseTask.task_id,
      ),
    ).toBe(false);
  });

  it("displays delivery evidence and Accept/Return controls for assigned independent verifier when expanded", () => {
    const qa: PrincipalV2 = {
      principal_id: "qa",
      kind: "agent",
      scopes: ["chat", "task:verify"],
    };
    const html = renderToStaticMarkup(
      <RoomV2TaskList
        roomId="main"
        workspaceId="phantom"
        tasks={[baseTask]}
        principal={qa}
        assignees={["node10/agy", "qa"]}
        focusedTaskId={baseTask.task_id}
        onDispatch={vi.fn(async () => null)}
      />,
    );

    expect(html).toContain('aria-expanded="true"');
    expect(html).toContain("Delivery Evidence (node10/agy)");
    expect(html).toContain("commit 1234567890");
    expect(html).toContain("RoomV2TaskList.tsx, roomV2.ts");
    expect(html).toContain("vitest 50/50, tsc 0 errors");
    expect(html).toContain("verify-report.md");
    expect(html).toContain("manual browser check pending");
    expect(html).toContain("Independent Verification");
    expect(html).toContain("Accept");
    expect(html).toContain("Return");
    expect(html).not.toContain("Read-only:");
  });

  it("shows read-only guard and hides Accept/Return for task executor (no self-verify)", () => {
    const executor: PrincipalV2 = {
      principal_id: "node10/agy",
      kind: "agent",
      scopes: ["chat", "task:write", "task:verify"],
    };
    const selfAssignedTask: TaskView = {
      ...baseTask,
      verifier: "node10/agy",
    };
    const html = renderToStaticMarkup(
      <RoomV2TaskList
        roomId="main"
        workspaceId="phantom"
        tasks={[selfAssignedTask]}
        principal={executor}
        assignees={["node10/agy", "qa"]}
        focusedTaskId={selfAssignedTask.task_id}
        onDispatch={vi.fn(async () => null)}
      />,
    );

    expect(html).toContain(
      "Read-only: Self-verification is forbidden for task executors",
    );
    expect(html).not.toContain(">Accept<");
    expect(html).not.toContain(">Return<");
  });

  it("shows read-only guard when principal lacks task:verify scope", () => {
    const viewer: PrincipalV2 = {
      principal_id: "qa",
      kind: "agent",
      scopes: ["chat"],
    };
    const html = renderToStaticMarkup(
      <RoomV2TaskList
        roomId="main"
        workspaceId="phantom"
        tasks={[baseTask]}
        principal={viewer}
        assignees={["node10/agy", "qa"]}
        focusedTaskId={baseTask.task_id}
        onDispatch={vi.fn(async () => null)}
      />,
    );

    expect(html).toContain("Read-only: Missing task:verify scope");
  });

  it("collapses done and cancelled cards by default and shows verification verdict when expanded", () => {
    const doneTask: TaskView = {
      ...baseTask,
      stage: "done",
      verification: {
        verdict: "accept",
        verified_by: "qa",
        verified_at: "2026-12-29T01:25:00Z",
        evidence: ["independent vitest green"],
      },
    };
    const cancelledTask: TaskView = {
      ...baseTask,
      task_id: "RV2-CANCEL",
      goal: "Cancelled experiment",
      stage: "cancelled",
      cancel_reason: "Superseded",
    };

    const collapsedHtml = renderToStaticMarkup(
      <RoomV2TaskList
        roomId="main"
        workspaceId="phantom"
        tasks={[doneTask, cancelledTask]}
        principal={null}
        assignees={[]}
        onDispatch={vi.fn(async () => null)}
      />,
    );

    expect(collapsedHtml).toContain('aria-expanded="false"');
    expect(collapsedHtml).toContain("RV2-03");
    expect(collapsedHtml).toContain("RV2-CANCEL");
    expect(collapsedHtml).not.toContain("Accepted by qa");
    expect(collapsedHtml).not.toContain("Delivery Evidence");
    expect(collapsedHtml).not.toContain("Superseded");

    const expandedDoneHtml = renderToStaticMarkup(
      <RoomV2TaskList
        roomId="main"
        workspaceId="phantom"
        tasks={[doneTask, cancelledTask]}
        principal={null}
        assignees={[]}
        focusedTaskId={doneTask.task_id}
        onDispatch={vi.fn(async () => null)}
      />,
    );

    expect(expandedDoneHtml).toContain('aria-expanded="true"');
    expect(expandedDoneHtml).toContain("Accepted by qa");
    expect(expandedDoneHtml).toContain("Evidence: independent vitest green");
    expect(expandedDoneHtml).toContain("Delivery Evidence (node10/agy)");

    expect(isTaskCardExpanded(doneTask, {}, null)).toBe(false);
    expect(
      isTaskCardExpanded(doneTask, { [doneTask.task_id]: true }, null),
    ).toBe(true);
    expect(isTaskCardExpanded(doneTask, {}, doneTask.task_id)).toBe(true);
    expect(
      isTaskCardExpanded(
        doneTask,
        { [doneTask.task_id]: false },
        doneTask.task_id,
      ),
    ).toBe(false);
  });

  it("collapses verifier editor behind Assign/Change verifier button for creator and blocks device proxy verify", () => {
    const creatorAdmin: PrincipalV2 = {
      principal_id: "admin",
      kind: "human",
      scopes: ["chat", "task:write", "task:verify"],
    };
    const deviceProxy: PrincipalV2 = {
      principal_id: "admin",
      kind: "device",
      device_id: "badge-1",
      bound_human: "admin",
      scopes: ["chat", "task:verify"],
    };
    const unassignedTask: TaskView = {
      ...baseTask,
      verifier: undefined,
    };

    const unassignedHtml = renderToStaticMarkup(
      <RoomV2TaskList
        roomId="main"
        workspaceId="phantom"
        tasks={[unassignedTask]}
        principal={creatorAdmin}
        assignees={["admin/agy-pilot", "oraclevm/agy"]}
        focusedTaskId={unassignedTask.task_id}
        onDispatch={vi.fn(async () => null)}
      />,
    );
    expect(unassignedHtml).toContain("Assign verifier");
    expect(unassignedHtml).not.toContain(
      'aria-label="Set verifier for RV2-03"',
    );
    expect(unassignedHtml).toContain("creator: admin");
    expect(unassignedHtml).toContain('id="room-v2-verifiers"');
    expect(unassignedHtml).toContain('<option value="admin">');

    const assignedHtml = renderToStaticMarkup(
      <RoomV2TaskList
        roomId="main"
        workspaceId="phantom"
        tasks={[baseTask]}
        principal={creatorAdmin}
        assignees={["admin/agy-pilot", "oraclevm/agy"]}
        focusedTaskId={baseTask.task_id}
        onDispatch={vi.fn(async () => null)}
      />,
    );
    expect(assignedHtml).toContain("Change verifier");
    expect(assignedHtml).not.toContain('aria-label="Set verifier for RV2-03"');

    const deviceHtml = renderToStaticMarkup(
      <RoomV2TaskList
        roomId="main"
        workspaceId="phantom"
        tasks={[{ ...baseTask, verifier: "admin" }]}
        principal={deviceProxy}
        assignees={["admin/agy-pilot", "admin"]}
        focusedTaskId={baseTask.task_id}
        onDispatch={vi.fn(async () => null)}
      />,
    );
    expect(deviceHtml).toContain(
      "Read-only: Device credentials cannot perform independent verification",
    );
    expect(deviceHtml).not.toContain(">Accept<");
  });

  it("renders bidirectional discussion links gated by visibility and warns on duplicate task creation from same message", () => {
    const refVisible = { epoch: "ep-1", seq: 42 };
    const refHidden = { epoch: "ep-old", seq: 7 };
    const linkedTask: TaskView = {
      ...baseTask,
      task_id: "RV2-01",
      source_message: refVisible,
      linked_messages: [refVisible, refHidden],
    };
    const writer: PrincipalV2 = {
      principal_id: "admin",
      kind: "human",
      scopes: ["chat", "task:write"],
    };

    const html = renderToStaticMarkup(
      <RoomV2TaskList
        roomId="main"
        workspaceId="phantom"
        tasks={[linkedTask]}
        principal={writer}
        assignees={["admin/agy-pilot"]}
        focusedTaskId={linkedTask.task_id}
        draftSourceMessage={{
          ref: refVisible,
          previewText: "Fix RV2-01 linking",
        }}
        canViewMessage={(r) => r.epoch === "ep-1"}
        onJumpToMessage={vi.fn()}
        onDispatch={vi.fn(async () => null)}
      />,
    );

    expect(html).toContain("Source chat #42");
    expect(html).toContain("Message #42 already linked to RV2-01");
    expect(html).toContain("Discussion:");
    expect(html).toContain(">#42</button>");
    expect(html).toContain("#7 (unavailable)");
  });

  it("omits duplicate telemetry strip while rendering RV2-06 context pause, sharded reports, and unified arbiter guard", () => {
    const adminHuman: PrincipalV2 = {
      principal_id: "admin",
      kind: "human",
      scopes: ["chat", "task:write", "task:verify", "decision:approve"],
    };
    const deviceUser: PrincipalV2 = {
      principal_id: "admin",
      kind: "device",
      device_id: "badge-1",
      scopes: ["chat", "task:write"],
    };
    const pausedShardedTask: TaskView = {
      ...baseTask,
      task_id: "RV2-06-S",
      stage: "in_progress",
      paused: true,
      pause_reason: "Contract v2 landed",
      context_diffs: [
        {
          kind: "contract",
          repo: "phantom",
          path: "docs/contract.md",
          from_rev: "v1",
          to_rev: "v2",
        },
      ],
      paused_via_dependencies: ["RV2-01"],
      blocked_by_decisions: ["DEC-CTX"],
      collaboration: {
        mode: "sharded",
        shards: [
          { shard_id: "rust", input_scope: "crates/phantom-room" },
          { shard_id: "web", input_scope: "src/features/room" },
        ],
      },
      shard_reports: {
        rust: {
          shard_id: "rust",
          input: "crates/phantom-room",
          command: "cargo test -p phantom-room",
          exit_code: 0,
          summary: "36 passed",
        },
      },
    };
    const arbiterTask: TaskView = {
      ...baseTask,
      task_id: "RV2-06-A",
      stage: "open",
      collaboration: {
        mode: "unified_arbiter",
        arbiter: "admin",
        candidates: [
          { candidate_id: "c1", rev: "sha1", summary: "Option 1" },
          { candidate_id: "c2", rev: "sha2", summary: "Option 2" },
        ],
      },
    };
    const telemetry = [
      {
        principal_id: "node10/codex",
        peer: "node10",
        availability: "quota_exhausted" as const,
        quota: "exhausted" as const,
        remaining_pct: 0,
        source: "self_report",
        observed_at: "2026-12-29T05:00:00Z",
        ttl_secs: 300,
        active_tasks: 0,
        stale: false,
      },
      {
        principal_id: "oraclevm/agy",
        peer: "oraclevm",
        availability: "online" as const,
        quota: "available" as const,
        remaining_pct: 88,
        source: "self_report",
        observed_at: "2026-12-29T05:00:00Z",
        ttl_secs: 300,
        active_tasks: 0,
        stale: false,
      },
    ];

    const pausedHtml = renderToStaticMarkup(
      <RoomV2TaskList
        roomId="main"
        workspaceId="phantom"
        tasks={[pausedShardedTask, arbiterTask]}
        principal={adminHuman}
        assignees={["oraclevm/agy"]}
        telemetry={telemetry}
        focusedTaskId="RV2-06-S"
        onDispatch={vi.fn(async () => null)}
      />,
    );

    expect(pausedHtml).not.toContain("quota_exhausted/exhausted");
    expect(pausedHtml).not.toContain("online/available");
    expect(pausedHtml).not.toContain("node10/codex");
    expect(pausedHtml).toContain(
      "Paused by Context Change: Contract v2 landed",
    );
    expect(pausedHtml).toContain("docs/contract.md (v1 -&gt; v2)");
    expect(pausedHtml).toContain(
      "Re-approve invalidated decisions first: DEC-CTX",
    );
    expect(pausedHtml).toContain("exit=0 | 36 passed");
    expect(pausedHtml).toContain("pending");

    const arbiterHtml = renderToStaticMarkup(
      <RoomV2TaskList
        roomId="main"
        workspaceId="phantom"
        tasks={[pausedShardedTask, arbiterTask]}
        principal={adminHuman}
        assignees={["oraclevm/agy"]}
        telemetry={telemetry}
        focusedTaskId="RV2-06-A"
        onDispatch={vi.fn(async () => null)}
      />,
    );
    expect(arbiterHtml).toContain("Record Ruling");

    const deviceHtml = renderToStaticMarkup(
      <RoomV2TaskList
        roomId="main"
        workspaceId="phantom"
        tasks={[arbiterTask]}
        principal={deviceUser}
        assignees={[]}
        focusedTaskId="RV2-06-A"
        onDispatch={vi.fn(async () => null)}
      />,
    );
    expect(deviceHtml).toContain("Arbiter read-only:");
    expect(deviceHtml).not.toContain("Record Ruling");
  });

  it("renders visible labels, safe default assignee, human verifier suggestion, Active/All/Done filters, formatted checks, and shortened delivery IDs", () => {
    const adminHuman: PrincipalV2 = {
      principal_id: "admin",
      kind: "human",
      scopes: ["chat", "task:write", "task:verify"],
    };
    const fullDeliveryId = "20238efc1539e68cbcfa8c800b1b2c91";
    const activeTask: TaskView = {
      ...baseTask,
      task_id: "T-ACTIVE",
      stage: "in_review",
      submission: {
        submitted_by: "oraclevm/agy",
        submitted_at: "2026-12-29T06:10:00Z",
        changes: ["RoomV2TaskList.tsx"],
        artifacts: [],
        checks: [
          '{"command":"cargo test","exit":0,"passed":171}',
          "tsc --noEmit (0 errors)",
        ],
        gaps: [],
      },
      deliveries: [
        {
          delivery_id: fullDeliveryId,
          attempt: 1,
          recipient: "oraclevm/agy",
          state: "unknown",
          events: ["registered", "unknown"],
          retry_count: 0,
          last_at: "2026-12-29T06:10:00Z",
        },
      ],
    };
    const closedTask: TaskView = {
      ...baseTask,
      task_id: "T-CLOSED",
      goal: "Completed polish item",
      stage: "done",
    };

    const htmlWithUncertainAssignees = renderToStaticMarkup(
      <RoomV2TaskList
        roomId="main"
        workspaceId="phantom"
        tasks={[activeTask, closedTask]}
        principal={adminHuman}
        assignees={["node10/v1-only", "oraclevm/agy"]}
        focusedTaskId="T-ACTIVE"
        draftSourceMessage={{
          ref: { epoch: "ep-1", seq: 10 },
          previewText: "Polish task list",
        }}
        onDispatch={vi.fn(async () => null)}
      />,
    );

    expect(htmlWithUncertainAssignees).toContain('for="task-goal"');
    expect(htmlWithUncertainAssignees).toContain('for="task-assignee"');
    expect(htmlWithUncertainAssignees).toContain('for="task-verifier"');
    expect(htmlWithUncertainAssignees).toContain('for="task-scope"');
    expect(htmlWithUncertainAssignees).toContain('for="task-acceptance"');
    expect(htmlWithUncertainAssignees).toContain('for="task-collab-mode"');
    expect(htmlWithUncertainAssignees).toMatch(
      /<input[^>]*id="task-assignee"[^>]*value=""[^>]*\/>/,
    );
    expect(htmlWithUncertainAssignees).toContain('list="room-v2-verifiers"');
    expect(htmlWithUncertainAssignees).toContain('<option value="admin">');

    expect(htmlWithUncertainAssignees).toContain("Active");
    expect(htmlWithUncertainAssignees).toContain("All");
    expect(htmlWithUncertainAssignees).toContain("Done");
    expect(htmlWithUncertainAssignees).toContain("T-ACTIVE");
    expect(htmlWithUncertainAssignees).not.toContain("T-CLOSED");

    expect(htmlWithUncertainAssignees).toContain(
      "cargo test (exit 0, 171 passed)",
    );
    expect(htmlWithUncertainAssignees).not.toContain('{"command":');

    expect(htmlWithUncertainAssignees).toContain(`title="${fullDeliveryId}"`);
    expect(htmlWithUncertainAssignees).toContain("(20238efc #1)");
    expect(htmlWithUncertainAssignees).not.toContain(`(${fullDeliveryId} #1)`);
    expect(htmlWithUncertainAssignees).toContain("Resend Locked");
    expect(htmlWithUncertainAssignees).toContain("Reconcile");

    const htmlWithTelemetryDefault = renderToStaticMarkup(
      <RoomV2TaskList
        roomId="main"
        workspaceId="phantom"
        tasks={[activeTask]}
        principal={adminHuman}
        assignees={["node10/v1-only", "oraclevm/agy"]}
        telemetry={[
          {
            principal_id: "node10/v1-only",
            peer: "node10",
            availability: "online",
            quota: "unknown",
            source: "peer_roster",
            observed_at: "2026-12-29T06:00:00Z",
            ttl_secs: 300,
            active_tasks: 0,
            stale: false,
          },
          {
            principal_id: "oraclevm/agy",
            peer: "oraclevm",
            availability: "online",
            quota: "available",
            remaining_pct: 90,
            source: "self_report",
            observed_at: "2026-12-29T06:00:00Z",
            ttl_secs: 300,
            active_tasks: 0,
            stale: false,
          },
        ]}
        draftSourceMessage={{
          ref: { epoch: "ep-1", seq: 11 },
          previewText: "Dispatch to reported v2 agent",
        }}
        onDispatch={vi.fn(async () => null)}
      />,
    );
    expect(htmlWithTelemetryDefault).toMatch(
      /<input[^>]*id="task-assignee"[^>]*value="oraclevm\/agy"[^>]*\/>/,
    );

    expect(resolveTaskFilter([activeTask, closedTask], null)).toBe("active");
    expect(resolveTaskFilter([closedTask], null)).toBe("all");
    expect(resolveTaskFilter([activeTask, closedTask], "done")).toBe("done");
    expect(
      resolveTaskFilter([activeTask, closedTask], null, closedTask.task_id),
    ).toBe("all");
    expect(
      filterTasksByStatus([activeTask, closedTask], "active").map(
        (t) => t.task_id,
      ),
    ).toEqual(["T-ACTIVE"]);
    expect(
      filterTasksByStatus([activeTask, closedTask], "done").map(
        (t) => t.task_id,
      ),
    ).toEqual(["T-CLOSED"]);
    expect(
      filterTasksByStatus([activeTask, closedTask], "all").map(
        (t) => t.task_id,
      ),
    ).toEqual(["T-ACTIVE", "T-CLOSED"]);
    expect(
      buildVerifierSuggestions(["node10/agy", "oraclevm/agy"], adminHuman),
    ).toEqual(["admin", "node10/agy", "oraclevm/agy"]);
  });
});

describe("Room task drafts", () => {
  const ref = { epoch: "ep-1", seq: 42 };
  const saved = {
    room: "main",
    assignee: "remote/agy2",
    goal: "Check records",
    scope: ["backend/test.go"],
    acceptance: ["Verify records", "Report failures"],
  };
  function render(data: unknown) {
    return renderToStaticMarkup(
      <RoomV2TaskList
        roomId="main"
        workspaceId="/project"
        tasks={[]}
        principal={{
          principal_id: "admin",
          kind: "human",
          scopes: ["task:write", "task:verify"],
        }}
        assignees={["other/agy", saved.assignee]}
        draftSourceMessage={taskDraftFromMessage(
          ref,
          "Chat text",
          saved.assignee,
          "main",
          data,
        )}
        onDispatch={vi.fn(async () => null)}
      />,
    );
  }
  it("prefills an editable linked task and keeps verification independent", () => {
    const html = render(saved);
    for (const value of [
      "Check records",
      "remote/agy2",
      "backend/test.go",
      "Verify records, Report failures",
      "admin",
    ]) {
      expect(html).toContain(`value="${value}"`);
    }
    expect(html).not.toMatch(
      /<button[^>]* disabled=""[^>]*>Create &amp; Dispatch/,
    );
    expect(html).toContain("Source chat #42");
  });
  it("blocks incomplete or mismatched drafts before submission", () => {
    for (const data of [
      undefined,
      { ...saved, scope: [] },
      { ...saved, acceptance: [", "] },
      { ...saved, room: "elsewhere" },
      { ...saved, assignee: "other/agy" },
    ]) {
      const html = render(data);
      expect(html).toContain("Enter at least one scope path.");
      expect(html).toContain("Enter at least one acceptance criterion.");
      expect(html).toMatch(
        /<button[^>]* disabled=""[^>]*>Create &amp; Dispatch/,
      );
      expect(html).not.toContain("backend/test.go");
    }
  });

  it("displays independent Created, Delivery, Claimed, and Verified statuses on expanded cards", () => {
    const task: TaskView = {
      ...baseTask,
      task_id: "RV21-STAGES",
      stage: "in_progress",
      deliveries: [
        {
          delivery_id: "abcdef1234567890",
          attempt: 1,
          recipient: "node10/agy",
          state: "unknown",
          events: ["registered", "unknown"],
          retry_count: 0,
          last_at: "2026-12-30T12:00:00Z",
        },
      ],
      verification: {
        verdict: "return",
        verified_by: "admin",
        verified_at: "2026-12-30T12:05:00Z",
        evidence: ["narrow check"],
        reason: "Wrap controls",
      },
    };
    const html = renderToStaticMarkup(
      <RoomV2TaskList
        roomId="main"
        workspaceId="/opt/projects/phantomv1.5"
        tasks={[task]}
        principal={{
          principal_id: "admin",
          kind: "human",
          scopes: ["chat", "task:write", "task:verify"],
        }}
        assignees={["node10/agy"]}
        focusedTaskId={task.task_id}
        onDispatch={vi.fn(async () => null)}
      />,
    );

    expect(html).toContain('aria-label="Independent task lifecycle statuses"');
    expect(html).toContain(">Created<");
    expect(html).toContain(">Delivery<");
    expect(html).toContain(">Unknown<");
    expect(html).toContain(">Claimed<");
    expect(html).toContain(">In progress<");
    expect(html).toContain(">Verified<");
    expect(html).toContain(">Returned<");
  });
});
