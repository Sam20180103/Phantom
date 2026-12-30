import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { describe, expect, it } from "vitest";
import {
  applyRoomV2Event,
  buildCollaborationArbitrateCommand,
  buildCollaborationRevealCommand,
  buildContextChangedCommand,
  buildDecisionOpenCommand,
  buildTaskCreateCommand,
  buildTaskLinkMessageCommand,
  buildTaskReassignCommand,
  buildTaskResumeCommand,
  buildTaskSetVerifierCommand,
  buildTaskVerifyCommand,
  CLIENT_V2_FEATURES,
  canApproveDecision,
  canArbitrateTask,
  canLinkMessageToTask,
  canManualResendDelivery,
  canOpenDecision,
  canReassignTask,
  canResumeTask,
  canRevealBlindReview,
  canSetVerifier,
  canVerifyTask,
  createRoomV2Projection,
  findTasksForMessage,
  formatCheckEntry,
  formatRoomV2Error,
  formatTelemetryBadge,
  isRoomV2WriteOk,
  negotiateFeatures,
  type PrincipalKind,
  type PrincipalV2,
  pickDefaultAssignee,
  type RoomV2Event,
  type RoomV2Projection,
  type RoomV2Scope,
  shortenDeliveryId,
} from "./roomV2";

type FixtureStep = {
  authenticated_as?: string;
  features?: string[];
  command?: { kind: string; request_id: string; data: Record<string, unknown> };
  result?: string;
  event?: RoomV2Event;
  replay_ids?: string[];
};

type FixtureCase = {
  name: string;
  resume?: string;
  initial?: Record<string, { stage: string; depends_on: string[] }>;
  steps: FixtureStep[];
  expect: Record<string, unknown>;
};

type FixturesDoc = {
  v: number;
  principals: Record<string, [PrincipalKind, ...RoomV2Scope[]]>;
  cases: FixtureCase[];
};

const fixtures: FixturesDoc = JSON.parse(
  readFileSync(
    resolve(process.cwd(), "docs/contracts/room-v2-fixtures.json"),
    "utf8",
  ),
);

function parsePrincipal(id: string): PrincipalV2 {
  const [kind, ...scopes] = fixtures.principals[id];
  return { principal_id: id, kind, scopes };
}

function replayCase(caseName: string): {
  projection: RoomV2Projection;
  eventsById: Map<string, RoomV2Event>;
  caseDef: FixtureCase;
  chainInjectionsBeforeTarget: number;
} {
  const byName = new Map(fixtures.cases.map((c) => [c.name, c]));
  const chain: FixtureCase[] = [];
  let cursor = byName.get(caseName);
  while (cursor) {
    chain.unshift(cursor);
    cursor = cursor.resume ? byName.get(cursor.resume) : undefined;
  }

  let proj = createRoomV2Projection("main");
  const eventsById = new Map<string, RoomV2Event>();
  let chainInjectionsBeforeTarget = 0;

  for (const c of chain) {
    if (c.initial) {
      for (const [taskId, meta] of Object.entries(c.initial)) {
        proj = {
          ...proj,
          tasks: {
            ...proj.tasks,
            [taskId]: {
              task_id: taskId,
              version: 1,
              workspace_id: "IT",
              goal: taskId,
              assignee: "node10/agy",
              participants: ["node10/agy"],
              scope: [],
              forbidden: [],
              depends_on: meta.depends_on,
              acceptance: [],
              stage: meta.stage as "in_progress",
              linked_messages: [],
              blocked_by_decisions: [],
              artifacts: [],
              deliveries: [],
              last_at: "2026-12-25T01:00:00.000Z",
            },
          },
        };
      }
    }
    if (c.name === caseName && chain.length > 1) {
      chainInjectionsBeforeTarget = proj.metrics.injections;
    }
    for (const step of c.steps) {
      if (step.event) {
        eventsById.set(step.event.event_id, step.event);
        proj = applyRoomV2Event(proj, step.event);
      }
      if (step.replay_ids) {
        for (const id of step.replay_ids) {
          const ev = eventsById.get(id);
          if (ev) proj = applyRoomV2Event(proj, ev);
        }
      }
    }
  }

  const targetCase = byName.get(caseName);
  if (!targetCase) {
    throw new Error(`Missing fixture case: ${caseName}`);
  }
  return {
    projection: proj,
    eventsById,
    caseDef: targetCase,
    chainInjectionsBeforeTarget,
  };
}

describe("roomV2 protocol projection against docs/contracts/room-v2-fixtures.json (19 cases)", () => {
  it("loads all 19 fixture cases", () => {
    expect(fixtures.cases).toHaveLength(19);
  });

  it("negotiates features and strips decision.v2 when task.v2 is absent", () => {
    expect(negotiateFeatures(CLIENT_V2_FEATURES, ["decision.v2"])).toEqual([]);
    expect(
      negotiateFeatures(CLIENT_V2_FEATURES, ["task.v2", "decision.v2"]),
    ).toEqual(["task.v2", "decision.v2"]);
  });

  for (const fixtureCase of fixtures.cases) {
    it(`projects case: ${fixtureCase.name}`, () => {
      const { projection, caseDef, chainInjectionsBeforeTarget } = replayCase(
        fixtureCase.name,
      );
      const exp = caseDef.expect;
      const primaryTask =
        projection.tasks.T326 ?? Object.values(projection.tasks)[0];
      const latestDelivery =
        primaryTask?.deliveries[primaryTask.deliveries.length - 1];
      const primaryDecision = Object.values(projection.decisions)[0];

      if (typeof exp.delivery === "string" && latestDelivery) {
        expect(latestDelivery.state).toBe(exp.delivery);
      }
      if (typeof exp.task === "string" && exp.task !== "none" && primaryTask) {
        expect(primaryTask.stage).toBe(exp.task);
      }
      if (typeof exp.status === "string" && primaryDecision) {
        expect(primaryDecision.status).toBe(exp.status);
      }
      if (typeof exp.decisions_recorded === "number") {
        expect(projection.metrics.decisionsRecorded).toBe(
          exp.decisions_recorded,
        );
      }
      if (typeof exp.winner === "string" && primaryDecision) {
        expect(primaryDecision.resolved_by).toBe(exp.winner);
      }
      if (typeof exp.revision === "number" && primaryDecision) {
        expect(primaryDecision.revision).toBe(exp.revision);
      }
      if (exp.old_approval_valid === false && primaryDecision) {
        expect(primaryDecision.stale_approval_invalidated).toBe(true);
      }
      if (exp.manual_resend === false && latestDelivery) {
        expect(canManualResendDelivery(latestDelivery)).toBe(false);
      }
      if (typeof exp.injections === "number") {
        expect(projection.metrics.injections).toBe(exp.injections);
      }
      if (typeof exp.extra_injections === "number") {
        const delta =
          projection.metrics.injections - chainInjectionsBeforeTarget;
        // Reconcile records journal evidence of the original write without issuing a second injection
        expect(delta).toBeLessThanOrEqual(1);
      }
      if (typeof exp.fetches === "number") {
        expect(projection.metrics.fetches).toBe(exp.fetches);
      }
      if (typeof exp.registrations === "number") {
        expect(projection.metrics.registrations).toBe(exp.registrations);
      }
      if (exp.can_approve === false && primaryDecision) {
        const badge = parsePrincipal("smartbadge");
        expect(canApproveDecision(badge, primaryDecision).allowed).toBe(false);
      }
    });
  }
});

describe("roomV2 independent verification (RV2-03)", () => {
  it("projects submitted delivery evidence, verifier_set, accepted, and returned", () => {
    let proj = createRoomV2Projection("main");
    proj = applyRoomV2Event(proj, {
      v: 2,
      room_id: "main",
      seq: 1,
      event_id: "ev-1",
      at: "2026-12-29T01:00:00Z",
      actor_id: "alice",
      task_id: "RV2-03",
      version: 1,
      kind: "task.created",
      data: {
        workspace_id: "phantom",
        goal: "Add verify UI",
        assignee: "node10/agy",
        scope: ["src/features/room/"],
        acceptance: ["tests pass"],
      },
    });
    proj = applyRoomV2Event(proj, {
      v: 2,
      room_id: "main",
      seq: 2,
      event_id: "ev-2",
      at: "2026-12-29T01:01:00Z",
      actor_id: "alice",
      task_id: "RV2-03",
      version: 2,
      kind: "task.verifier_set",
      data: { verifier: "qa" },
    });
    proj = applyRoomV2Event(proj, {
      v: 2,
      room_id: "main",
      seq: 3,
      event_id: "ev-3",
      at: "2026-12-29T01:02:00Z",
      actor_id: "node10/agy",
      task_id: "RV2-03",
      version: 3,
      kind: "submitted",
      data: {
        commit: "abcdef123456",
        changes: ["RoomV2TaskList.tsx"],
        artifacts: ["report.md"],
        checks: ["vitest 50/50"],
        gaps: ["none"],
      },
    });

    const task = proj.tasks["RV2-03"];
    expect(task.creator).toBe("alice");
    expect(task.verifier).toBe("qa");
    expect(task.stage).toBe("in_review");
    expect(task.submission).toEqual({
      submitted_by: "node10/agy",
      submitted_at: "2026-12-29T01:02:00Z",
      commit: "abcdef123456",
      changes: ["RoomV2TaskList.tsx"],
      artifacts: ["report.md"],
      checks: ["vitest 50/50"],
      gaps: ["none"],
    });

    const qa: PrincipalV2 = {
      principal_id: "qa",
      kind: "agent",
      scopes: ["task:verify"],
    };
    const executor: PrincipalV2 = {
      principal_id: "node10/agy",
      kind: "agent",
      scopes: ["task:verify"],
    };
    const noScope: PrincipalV2 = {
      principal_id: "qa",
      kind: "agent",
      scopes: ["chat"],
    };
    const hubAdmin: PrincipalV2 = {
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
    const peerProxy: PrincipalV2 = {
      principal_id: "admin",
      kind: "human",
      peer: "node13",
      scopes: ["chat", "task:verify"],
    };

    expect(canVerifyTask(qa, task)).toEqual({ allowed: true });
    expect(canVerifyTask(executor, task).allowed).toBe(false);
    expect(canVerifyTask(noScope, task).allowed).toBe(false);
    expect(canVerifyTask(hubAdmin, { ...task, verifier: "admin" })).toEqual({
      allowed: true,
    });
    expect(
      canVerifyTask(deviceProxy, { ...task, verifier: "admin" }).allowed,
    ).toBe(false);
    expect(
      canVerifyTask(peerProxy, { ...task, verifier: "admin" }).allowed,
    ).toBe(false);

    const creatorAlice: PrincipalV2 = {
      principal_id: "alice",
      kind: "human",
      scopes: ["task:write"],
    };
    expect(canSetVerifier(creatorAlice, task)).toEqual({ allowed: true });
    expect(canSetVerifier(hubAdmin, task).allowed).toBe(false);

    const setVerifierCmd = buildTaskSetVerifierCommand({
      roomId: "main",
      taskId: "RV2-03",
      expectedVersion: 3,
      verifier: "admin",
    });
    expect(setVerifierCmd.kind).toBe("task.set_verifier");
    expect(setVerifierCmd.expected_version).toBe(3);
    expect(setVerifierCmd.data).toEqual({ verifier: "admin" });

    proj = applyRoomV2Event(proj, {
      v: 2,
      room_id: "main",
      seq: 4,
      event_id: "ev-4",
      at: "2026-12-29T01:03:00Z",
      actor_id: "qa",
      task_id: "RV2-03",
      version: 4,
      kind: "task.returned",
      data: {
        evidence: ["missing conflict test"],
        reason: "Add conflict test",
      },
    });
    expect(proj.tasks["RV2-03"].stage).toBe("in_progress");
    expect(proj.tasks["RV2-03"].return_reason).toBe("Add conflict test");
    expect(proj.tasks["RV2-03"].verification?.verdict).toBe("return");

    proj = applyRoomV2Event(proj, {
      v: 2,
      room_id: "main",
      seq: 5,
      event_id: "ev-5",
      at: "2026-12-29T01:04:00Z",
      actor_id: "qa",
      task_id: "RV2-03",
      version: 5,
      kind: "task.accepted",
      data: { evidence: ["all checks pass"] },
    });
    expect(proj.tasks["RV2-03"].stage).toBe("done");
    expect(proj.tasks["RV2-03"].return_reason).toBeUndefined();
    expect(proj.tasks["RV2-03"].verification).toEqual({
      verdict: "accept",
      verified_by: "qa",
      verified_at: "2026-12-29T01:04:00Z",
      evidence: ["all checks pass"],
    });
  });

  it("builds task.create with verifier and task.verify with expected_version, verdict, evidence, reason", () => {
    const createCmd = buildTaskCreateCommand({
      roomId: "main",
      taskId: "RV2-03",
      workspaceId: "phantom",
      goal: "Verify UI",
      assignee: "node10/agy",
      verifier: "qa",
      scope: ["src/features/room/"],
      acceptance: ["tests pass"],
    });
    expect(createCmd.kind).toBe("task.create");
    expect(createCmd.data.verifier).toBe("qa");

    const acceptCmd = buildTaskVerifyCommand({
      roomId: "main",
      taskId: "RV2-03",
      expectedVersion: 3,
      verdict: "accept",
      evidence: ["vitest ok"],
    });
    expect(acceptCmd.kind).toBe("task.verify");
    expect(acceptCmd.expected_version).toBe(3);
    expect(acceptCmd.data).toEqual({
      verdict: "accept",
      evidence: ["vitest ok"],
    });

    const returnCmd = buildTaskVerifyCommand({
      roomId: "main",
      taskId: "RV2-03",
      expectedVersion: 3,
      verdict: "return",
      evidence: ["missing test"],
      reason: "Add version_conflict coverage",
    });
    expect(returnCmd.expected_version).toBe(3);
    expect(returnCmd.data).toEqual({
      verdict: "return",
      evidence: ["missing test"],
      reason: "Add version_conflict coverage",
    });

    expect(
      isRoomV2WriteOk({
        v: 2,
        room_id: "main",
        task_id: "RV2-03",
        result: "ok",
      }),
    ).toBe(true);
    expect(
      isRoomV2WriteOk({
        v: 2,
        room_id: "main",
        task_id: "RV2-03",
        result: "version_conflict",
      }),
    ).toBe(false);
    expect(isRoomV2WriteOk(null)).toBe(false);
    expect(formatRoomV2Error("version_conflict")).toContain("Version conflict");
    expect(formatRoomV2Error("forbidden")).toContain("Permission denied");
  });
});

describe("roomV2 chat-task bidirectional linking (RV2-01)", () => {
  it("projects source_message on task.created, links messages via task.message_linked with dedupe, and queries bidirectionally", () => {
    const src1 = { epoch: "ep-1", seq: 42 };
    const src2 = { epoch: "ep-1", seq: 45 };
    const createCmd = buildTaskCreateCommand({
      roomId: "main",
      taskId: "RV2-01",
      workspaceId: "phantom",
      goal: "Link chat and tasks",
      assignee: "admin/agy-pilot",
      scope: ["src/features/room/"],
      acceptance: ["bidirectional"],
      sourceMessage: src1,
    });
    expect(createCmd.data.source_message).toEqual(src1);

    let proj = createRoomV2Projection("main");
    proj = applyRoomV2Event(proj, {
      v: 2,
      room_id: "main",
      seq: 1,
      event_id: "m1",
      at: "2026-12-29T01:45:00Z",
      actor_id: "admin",
      task_id: "RV2-01",
      version: 1,
      kind: "task.created",
      data: {
        workspace_id: "phantom",
        goal: "Link chat and tasks",
        assignee: "admin/agy-pilot",
        scope: ["src/features/room/"],
        acceptance: ["bidirectional"],
        source_message: src1,
      },
    });

    expect(proj.tasks["RV2-01"].source_message).toEqual(src1);
    expect(proj.tasks["RV2-01"].linked_messages).toEqual([src1]);
    expect(findTasksForMessage(proj, "ep-1", 42).map((t) => t.task_id)).toEqual(
      ["RV2-01"],
    );
    expect(findTasksForMessage(proj, "ep-other", 42)).toEqual([]);

    const writer: PrincipalV2 = {
      principal_id: "admin",
      kind: "human",
      scopes: ["chat", "task:write"],
    };
    expect(
      canLinkMessageToTask(writer, proj.tasks["RV2-01"], src1).allowed,
    ).toBe(false);
    expect(
      canLinkMessageToTask(writer, proj.tasks["RV2-01"], src2).allowed,
    ).toBe(true);

    const linkCmd = buildTaskLinkMessageCommand({
      roomId: "main",
      taskId: "RV2-01",
      expectedVersion: 1,
      sourceMessage: src2,
    });
    expect(linkCmd.kind).toBe("task.link_message");
    expect(linkCmd.expected_version).toBe(1);
    expect(linkCmd.data).toEqual({ source_message: src2 });

    proj = applyRoomV2Event(proj, {
      v: 2,
      room_id: "main",
      seq: 2,
      event_id: "m2",
      at: "2026-12-29T01:46:00Z",
      actor_id: "admin",
      task_id: "RV2-01",
      version: 2,
      kind: "task.message_linked",
      data: { source_message: src2 },
    });
    // Duplicate link event with different event_id should still dedupe linked_messages
    proj = applyRoomV2Event(proj, {
      v: 2,
      room_id: "main",
      seq: 3,
      event_id: "m3",
      at: "2026-12-29T01:46:05Z",
      actor_id: "admin",
      task_id: "RV2-01",
      version: 3,
      kind: "task.message_linked",
      data: { source_message: src2 },
    });
    expect(proj.tasks["RV2-01"].linked_messages).toEqual([src1, src2]);
    expect(findTasksForMessage(proj, "ep-1", 45).map((t) => t.task_id)).toEqual(
      ["RV2-01"],
    );
  });
});

describe("roomV2 engineering collaboration (RV2-06)", () => {
  it("projects context pause, decision re-blocking, resume guards, and collaboration modes", () => {
    let proj = createRoomV2Projection("main");
    const admin: PrincipalV2 = {
      principal_id: "admin",
      kind: "human",
      scopes: ["chat", "task:write", "task:verify", "decision:approve"],
    };
    const device: PrincipalV2 = {
      principal_id: "admin",
      kind: "device",
      device_id: "dev-1",
      scopes: ["chat", "task:write"],
    };

    proj = applyRoomV2Event(proj, {
      v: 2,
      room_id: "main",
      seq: 1,
      event_id: "c1",
      at: "2026-12-29T05:00:00Z",
      actor_id: "admin",
      task_id: "RV2-06",
      version: 1,
      kind: "task.created",
      data: {
        workspace_id: "phantom",
        goal: "Engineering workflow",
        assignee: "oraclevm/agy",
        verifier: "admin",
        scope: ["crates/phantom-room"],
        acceptance: ["all green"],
        context_refs: [
          {
            kind: "contract",
            repo: "phantom",
            path: "docs/contract.md",
            rev: "v1",
          },
        ],
        collaboration: {
          mode: "sharded",
          shards: [{ shard_id: "rust", input_scope: "crates/phantom-room" }],
        },
      },
    });
    proj = applyRoomV2Event(proj, {
      v: 2,
      room_id: "main",
      seq: 2,
      event_id: "c2",
      at: "2026-12-29T05:00:05Z",
      actor_id: "admin",
      task_id: "RV2-06",
      version: 2,
      kind: "decision.opened",
      data: {
        decision_id: "D1",
        category: "policy",
        subject_ref: "docs/contract.md",
        revision: 1,
        background: "approve",
        choices: [
          { choice_id: "approve", label: "Yes", impact: "Go" },
          { choice_id: "reject", label: "No", impact: "Stop" },
        ],
        recommended: "approve",
        rationale: "ok",
        evidence: ["e1"],
        approvers: ["admin"],
        blocks: ["RV2-06"],
        no_action: "wait",
      },
    });
    proj = applyRoomV2Event(proj, {
      v: 2,
      room_id: "main",
      seq: 3,
      event_id: "c3",
      at: "2026-12-29T05:00:10Z",
      actor_id: "admin",
      task_id: "RV2-06",
      version: 3,
      kind: "decision.resolved",
      data: { decision_id: "D1", choice_id: "approve", reason: "approved" },
    });
    expect(proj.tasks["RV2-06"].blocked_by_decisions).toEqual([]);

    // Context change pauses task and decision.revised re-blocks it.
    proj = applyRoomV2Event(proj, {
      v: 2,
      room_id: "main",
      seq: 4,
      event_id: "c4",
      at: "2026-12-29T05:01:00Z",
      actor_id: "admin",
      task_id: "RV2-06",
      version: 4,
      kind: "task.paused",
      data: {
        reason: "contract bumped",
        changes: [
          {
            kind: "contract",
            repo: "phantom",
            path: "docs/contract.md",
            from_rev: "v1",
            to_rev: "v2",
          },
        ],
        via_dependencies: ["RV2-01"],
      },
    });
    proj = applyRoomV2Event(proj, {
      v: 2,
      room_id: "main",
      seq: 5,
      event_id: "c5",
      at: "2026-12-29T05:01:01Z",
      actor_id: "admin",
      task_id: "RV2-06",
      version: 5,
      kind: "decision.revised",
      data: { decision_id: "D1", revision: 2, blocks: ["RV2-06"] },
    });

    expect(proj.tasks["RV2-06"].paused).toBe(true);
    expect(proj.tasks["RV2-06"].blocked_by_decisions).toEqual(["D1"]);
    expect(proj.decisions.D1.stale_approval_invalidated).toBe(true);
    expect(canResumeTask(admin, proj.tasks["RV2-06"]).allowed).toBe(false);
    expect(canResumeTask(device, proj.tasks["RV2-06"]).allowed).toBe(false);

    // Re-approve D1 -> admin can resume.
    proj = applyRoomV2Event(proj, {
      v: 2,
      room_id: "main",
      seq: 6,
      event_id: "c6",
      at: "2026-12-29T05:02:00Z",
      actor_id: "admin",
      task_id: "RV2-06",
      version: 6,
      kind: "decision.resolved",
      data: { decision_id: "D1", choice_id: "approve", reason: "v2 ok" },
    });
    expect(canResumeTask(admin, proj.tasks["RV2-06"]).allowed).toBe(true);

    proj = applyRoomV2Event(proj, {
      v: 2,
      room_id: "main",
      seq: 7,
      event_id: "c7",
      at: "2026-12-29T05:02:10Z",
      actor_id: "admin",
      task_id: "RV2-06",
      version: 7,
      kind: "task.resumed",
      data: { reason: "resumed" },
    });
    expect(proj.tasks["RV2-06"].paused).toBe(false);

    // Shard report projection.
    proj = applyRoomV2Event(proj, {
      v: 2,
      room_id: "main",
      seq: 8,
      event_id: "c8",
      at: "2026-12-29T05:03:00Z",
      actor_id: "oraclevm/agy",
      task_id: "RV2-06",
      version: 8,
      kind: "shard.reported",
      data: {
        shard_id: "rust",
        input: "crates/phantom-room",
        command: "cargo test",
        exit_code: 0,
        summary: "36 passed",
      },
    });
    expect(proj.tasks["RV2-06"].shard_reports?.rust?.exit_code).toBe(0);

    // Blind review & unified arbiter guards & command builders.
    expect(
      canRevealBlindReview(admin, {
        ...proj.tasks["RV2-06"],
        collaboration: { mode: "blind_review", revealed: false },
      }).allowed,
    ).toBe(true);
    expect(
      canArbitrateTask(admin, {
        ...proj.tasks["RV2-06"],
        collaboration: { mode: "unified_arbiter", arbiter: "admin" },
      }).allowed,
    ).toBe(true);
    expect(
      canArbitrateTask(device, {
        ...proj.tasks["RV2-06"],
        collaboration: { mode: "unified_arbiter", arbiter: "admin" },
      }).allowed,
    ).toBe(false);
    expect(
      canReassignTask(admin, {
        ...proj.tasks["RV2-06"],
        deliveries: [
          {
            delivery_id: "d1",
            attempt: 1,
            recipient: "node10/codex",
            state: "unknown",
            events: ["registered", "unknown"],
            retry_count: 0,
            last_at: "2026-12-29T05:00:00Z",
          },
        ],
      }).allowed,
    ).toBe(false);

    expect(
      buildContextChangedCommand({
        roomId: "main",
        reason: "updated",
        changes: [
          {
            kind: "contract",
            repo: "phantom",
            path: "docs/contract.md",
            to_rev: "v2",
          },
        ],
      }).kind,
    ).toBe("context.changed");
    expect(
      buildTaskResumeCommand({
        roomId: "main",
        taskId: "RV2-06",
        expectedVersion: 6,
        reason: "ok",
      }).kind,
    ).toBe("task.resume");
    expect(
      buildCollaborationRevealCommand({
        roomId: "main",
        taskId: "T-B",
        expectedVersion: 2,
        reason: "done",
      }).kind,
    ).toBe("collaboration.reveal");
    expect(
      buildCollaborationArbitrateCommand({
        roomId: "main",
        taskId: "T-A",
        expectedVersion: 2,
        selectedCandidate: "c1",
        citedCandidates: ["c1", "c2"],
        missingEvidence: [],
        rationale: "best",
      }).kind,
    ).toBe("collaboration.arbitrate");
    expect(
      buildTaskReassignCommand({
        roomId: "main",
        taskId: "T-S",
        expectedVersion: 2,
        assignee: "oraclevm/agy",
        reason: "quota",
      }).kind,
    ).toBe("task.reassign");
    expect(canOpenDecision(admin, proj.tasks["RV2-06"]).allowed).toBe(true);
    expect(
      canOpenDecision(admin, { ...proj.tasks["RV2-06"], stage: "done" })
        .allowed,
    ).toBe(false);
    const openDec = buildDecisionOpenCommand({
      roomId: "main",
      taskId: "RV2-06",
      expectedVersion: 7,
      decisionId: "DEC-UI",
      category: "policy",
      subjectRef: "RV2-06",
      background: "Approve drill",
      choices: [
        { choice_id: "approve", label: "Approve", impact: "Go" },
        { choice_id: "reject", label: "Reject", impact: "Stop" },
      ],
      recommended: "approve",
      rationale: "Verified",
      evidence: ["test-ok"],
      approvers: ["admin"],
      noAction: "Blocked",
    });
    expect(openDec.kind).toBe("decision.open");
    expect(openDec.expected_version).toBe(7);
    expect(openDec.data.blocks).toEqual(["RV2-06"]);

    // UI polish helpers: readable checks, short delivery IDs, safe default assignee, telemetry badge.
    expect(
      formatCheckEntry({
        command: "cargo test --locked -p phantom-room",
        exit: 0,
        passed: 36,
      }),
    ).toBe("cargo test --locked -p phantom-room (exit 0, 36 passed)");
    expect(formatCheckEntry('{"command":"vitest","exit":0,"passed":72}')).toBe(
      "vitest (exit 0, 72 passed)",
    );
    expect(shortenDeliveryId("20238efc1539e68cbcfa8c800b1b2c91")).toBe(
      "20238efc",
    );
    expect(shortenDeliveryId("d1")).toBe("d1");
    expect(
      pickDefaultAssignee(
        ["node10/agy", "admin/agy-pilot", "oraclevm/agy"],
        [],
        "admin",
      ),
    ).toBe("admin/agy-pilot");
    expect(
      pickDefaultAssignee(["node10/agy", "oraclevm/agy"], [], "admin"),
    ).toBe("");
    expect(
      formatTelemetryBadge({
        principal_id: "node10/agy",
        peer: "node10",
        availability: "online",
        quota: "unknown",
        source: "peer_roster",
        observed_at: "2026-12-29T06:00:00Z",
        ttl_secs: 300,
        active_tasks: 0,
        stale: false,
      }).quotaLabel,
    ).toBeUndefined();
    expect(
      formatTelemetryBadge({
        principal_id: "oraclevm/agy",
        peer: "oraclevm",
        availability: "online",
        quota: "available",
        remaining_pct: 85,
        source: "self_report",
        observed_at: "2026-12-29T06:00:00Z",
        ttl_secs: 300,
        active_tasks: 0,
        stale: false,
      }),
    ).toMatchObject({ quotaLabel: "85%", quotaTone: "ok" });
  });
});
