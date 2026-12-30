import { RoomV2DecisionCenter } from "@/features/room/components/RoomV2DecisionCenter";
import {
  canApproveDecision,
  type DecisionView,
  type PrincipalV2,
  type TaskView,
} from "@/features/room/lib/roomV2";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";

const pendingDecision: DecisionView = {
  decision_id: "D-RV2-04",
  task_id: "RV2-04",
  category: "policy",
  subject_ref: "policy/v1",
  revision: 2,
  background: "Confirm device token cannot approve human decisions",
  choices: [
    { choice_id: "approve", label: "Approve", impact: "Apply policy" },
    { choice_id: "reject", label: "Reject", impact: "Keep draft" },
  ],
  recommended: "approve",
  rationale: "Strict RV2-04 separation",
  evidence: ["credentials.rs"],
  approvers: ["admin"],
  blocks: ["RV2-04"],
  no_action: "Stays pending",
  deadline: "2026-12-30T10:00:00Z",
  status: "pending",
  stale_approval_invalidated: true,
  last_at: "2026-12-29T10:00:00Z",
};

describe("RoomV2DecisionCenter RV2-04 guards", () => {
  it("blocks device credentials (even when bound_human is set) and peer proxies from approving", () => {
    const boundBadge: PrincipalV2 = {
      principal_id: "admin",
      kind: "device",
      device_id: "smartbadge-01",
      bound_human: "admin",
      scopes: ["chat", "decision:approve"],
    };
    const peerHuman: PrincipalV2 = {
      principal_id: "admin",
      kind: "human",
      peer: "oraclevm",
      scopes: ["chat", "decision:approve"],
    };
    const agentPrincipal: PrincipalV2 = {
      principal_id: "admin",
      kind: "agent",
      scopes: ["chat", "decision:approve"],
    };

    expect(canApproveDecision(boundBadge, pendingDecision).allowed).toBe(false);
    expect(canApproveDecision(peerHuman, pendingDecision).allowed).toBe(false);
    expect(canApproveDecision(agentPrincipal, pendingDecision).allowed).toBe(
      false,
    );

    const badgeHtml = renderToStaticMarkup(
      <RoomV2DecisionCenter
        roomId="main"
        decisions={[pendingDecision]}
        principal={boundBadge}
        onDispatch={vi.fn(async () => null)}
      />,
    );
    expect(badgeHtml).toContain("Read-only:");
    expect(badgeHtml).toContain("Prior approval invalidated by new revision 2");
    expect(badgeHtml).not.toContain(">Approve<");
    expect(badgeHtml).not.toContain(">Reject<");
  });

  it("renders approval controls for direct Hub-authenticated human approver", () => {
    const directHuman: PrincipalV2 = {
      principal_id: "admin",
      kind: "human",
      scopes: ["chat", "decision:approve"],
    };
    expect(canApproveDecision(directHuman, pendingDecision)).toEqual({
      allowed: true,
    });

    const html = renderToStaticMarkup(
      <RoomV2DecisionCenter
        roomId="main"
        decisions={[pendingDecision]}
        principal={directHuman}
        onDispatch={vi.fn(async () => null)}
      />,
    );
    expect(html).toContain(">Approve<");
    expect(html).toContain(">Reject<");
    expect(html).not.toContain("Read-only:");
  });

  it("shows + New Decision only when an eligible active task exists", () => {
    const admin: PrincipalV2 = {
      principal_id: "admin",
      kind: "human",
      scopes: ["chat", "task:write", "decision:approve"],
    };
    const activeTask: TaskView = {
      task_id: "T-ACTIVE",
      version: 2,
      workspace_id: "phantom",
      creator: "admin",
      goal: "Drill task",
      assignee: "admin/agy-pilot",
      participants: ["admin/agy-pilot"],
      scope: ["src"],
      forbidden: [],
      depends_on: [],
      acceptance: ["ok"],
      stage: "open",
      linked_messages: [],
      blocked_by_decisions: [],
      artifacts: [],
      deliveries: [],
      last_at: "2026-12-29T10:00:00Z",
    };
    const doneTask: TaskView = {
      ...activeTask,
      task_id: "T-DONE",
      stage: "done",
    };

    const withActive = renderToStaticMarkup(
      <RoomV2DecisionCenter
        roomId="main"
        decisions={[]}
        tasks={[activeTask]}
        principal={admin}
        onDispatch={vi.fn(async () => null)}
      />,
    );
    expect(withActive).toContain("+ New Decision");

    const onlyDone = renderToStaticMarkup(
      <RoomV2DecisionCenter
        roomId="main"
        decisions={[]}
        tasks={[doneTask]}
        principal={admin}
        onDispatch={vi.fn(async () => null)}
      />,
    );
    expect(onlyDone).not.toContain("+ New Decision");
    expect(onlyDone).toContain("Create or select an active task");
  });
});
