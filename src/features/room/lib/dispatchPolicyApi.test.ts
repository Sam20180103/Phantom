import {
  buildConfirmPayload,
  buildDiscardPayload,
  createDispatchPolicyClient,
  DISPATCH_POLICY_ENDPOINT,
  DispatchPolicyApiError,
  type DispatchPolicyState,
  deriveTaskLifecycleStatus,
  evaluateDispatchGrant,
  filterSelectableTaskIds,
  formatExpiryTimestamp,
  parseDispatchPolicyState,
  runDispatchPolicyMutation,
  serializeDispatchPolicyPayload,
} from "@/features/room/lib/dispatchPolicyApi";
import type { TaskView } from "@/features/room/lib/roomV2";
import { describe, expect, it, vi } from "vitest";

const NOW_MS = Date.UTC(2026, 11, 30, 12, 0, 0);

function makePolicy(
  overrides: Partial<DispatchPolicyState> = {},
): DispatchPolicyState {
  return {
    project_id: "phantom-v21",
    grant_revision: "grant-rev-001",
    mode: "batch",
    expires_at_ms: NOW_MS + 3_600_000,
    revoked: false,
    coordinator: "admin/codex-pilot",
    tasks: [
      {
        task_id: "RV21-POLICY",
        goal: "Implement pure Rust policy module",
        assignee: "oraclevm/agy",
        scope: ["crates/phantom-room/src/policy.rs"],
        acceptance: ["Unknown policy defaults to deny"],
        reason: "Rust specialist on oraclevm with available quota",
        status: "dispatched",
        stage: "in_review",
        delivery: "acked",
      },
      {
        task_id: "RV21-SCHEDULE",
        goal: "Extend schedule recommendation",
        assignee: "oraclevm/agy",
        scope: ["crates/phantom-room/src/schedule.rs"],
        acceptance: ["Excludes offline and conflicted candidates"],
        reason: "Same Rust worktree lineage and active telemetry",
        status: "pending",
        stage: null,
        delivery: null,
      },
      {
        task_id: "RV21-UI",
        goal: "Build Room settings policy and batch confirmation UI",
        assignee: "node10/agy",
        scope: ["src/features/room", "src/features/settings"],
        acceptance: ["Covers manual, batch, automatic modes"],
        reason: "Frontend owner on node10",
        status: "pending",
        stage: null,
        delivery: null,
      },
      {
        task_id: "RV21-HUB",
        goal: "Simulate Hub takeover and recovery",
        assignee: "oraclevm/agy",
        scope: ["crates/phantom-server/src/room/migration.rs"],
        acceptance: ["Blocks dual-write and token transfer"],
        reason: "Isolated Rust Hub test environment",
        status: "pending",
        stage: null,
        delivery: null,
      },
      {
        task_id: "RV21-QA",
        goal: "Read-only adversarial review",
        assignee: "node3/agy",
        scope: ["docs/contracts"],
        acceptance: ["Covers spoofing, expiry, revocation"],
        reason: "Independent low-compute read-only reviewer",
        status: "pending",
        stage: null,
        delivery: null,
      },
    ],
    ...overrides,
  };
}

function jsonResponse(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { "Content-Type": "application/json" },
  });
}

describe("dispatchPolicyApi fetch wrapper & schema validation", () => {
  it("fetches same-origin GET /api/room/dispatch-policy and parses fixed 5-card payload", async () => {
    const expected = makePolicy();
    const fetchMock = vi.fn(async () => jsonResponse(expected));
    const client = createDispatchPolicyClient({ fetchImpl: fetchMock });

    const policy = await client.getPolicy();

    expect(policy).toEqual(expected);
    expect(fetchMock).toHaveBeenCalledWith(DISPATCH_POLICY_ENDPOINT, {
      method: "GET",
      credentials: "same-origin",
      headers: { Accept: "application/json" },
    });
  });

  it("classifies 401, 403, 404 HTML, 500 JSON, network, and malformed JSON failures", async () => {
    const cases: Array<{
      name: string;
      fetchImpl: typeof fetch;
      kind: DispatchPolicyApiError["kind"];
      match: string;
    }> = [
      {
        name: "401 unauthorized",
        fetchImpl: vi.fn(async () =>
          jsonResponse({ error: "login required" }, 401),
        ),
        kind: "unauthorized",
        match: "login required (HTTP 401)",
      },
      {
        name: "403 forbidden",
        fetchImpl: vi.fn(async () =>
          jsonResponse({ error: "admin required" }, 403),
        ),
        kind: "forbidden",
        match: "admin required (HTTP 403)",
      },
      {
        name: "409 conflict",
        fetchImpl: vi.fn(async () =>
          jsonResponse({ error: "stale grant_revision" }, 409),
        ),
        kind: "conflict",
        match: "stale grant_revision (HTTP 409)",
      },
      {
        name: "404 HTML fallback",
        fetchImpl: vi.fn(
          async () =>
            new Response("<!doctype html><html><body>Not Found</body></html>", {
              status: 404,
            }),
        ),
        kind: "unavailable",
        match:
          "Dispatch policy endpoint is not enabled on this Hub. (HTTP 404)",
      },
      {
        name: "500 server error",
        fetchImpl: vi.fn(async () =>
          jsonResponse({ message: "storage locked" }, 500),
        ),
        kind: "http",
        match: "storage locked (HTTP 500)",
      },
      {
        name: "network failure",
        fetchImpl: vi.fn(async () => {
          throw new Error("connection refused");
        }),
        kind: "network",
        match: "Failed to load dispatch policy: connection refused",
      },
      {
        name: "invalid JSON body",
        fetchImpl: vi.fn(
          async () => new Response("{not-json", { status: 200 }),
        ),
        kind: "invalid_response",
        match: "Hub returned invalid JSON for dispatch policy.",
      },
    ];

    for (const c of cases) {
      const client = createDispatchPolicyClient({ fetchImpl: c.fetchImpl });
      try {
        await client.getPolicy();
        expect.fail(`Expected ${c.name} to throw`);
      } catch (err) {
        expect(err).toBeInstanceOf(DispatchPolicyApiError);
        const apiErr = err as DispatchPolicyApiError;
        expect(apiErr.kind).toBe(c.kind);
        expect(apiErr.message).toContain(c.match);
      }
    }
  });

  it("fails closed on missing grant_revision, unknown mode, duplicate task_id, or invalid task fields", () => {
    expect(() =>
      parseDispatchPolicyState({ ...makePolicy(), grant_revision: "" }),
    ).toThrow("missing a valid grant_revision");

    expect(() =>
      parseDispatchPolicyState({ ...makePolicy(), mode: "auto_unsafe" }),
    ).toThrow("Unsupported dispatch policy mode");

    expect(() =>
      parseDispatchPolicyState({
        ...makePolicy(),
        tasks: [makePolicy().tasks[0], makePolicy().tasks[0]],
      }),
    ).toThrow("Duplicate task_id");

    expect(() =>
      parseDispatchPolicyState({
        ...makePolicy(),
        tasks: [{ ...makePolicy().tasks[0], status: "approved" }],
      }),
    ).toThrow("unsupported status");

    expect(() =>
      parseDispatchPolicyState({
        ...makePolicy(),
        tasks: [{ ...makePolicy().tasks[0], stage: 123 }],
      }),
    ).toThrow("stage must be a string or null");
  });

  it("serializes only allowed POST payloads with verbatim grant_revision and rejects invalid requests", () => {
    const rawRev = " rev-sha256:AbC+123= ";

    expect(
      JSON.parse(
        serializeDispatchPolicyPayload({
          action: "revoke",
          project_id: "phantom-v21",
          grant_revision: rawRev,
        }),
      ),
    ).toEqual({
      action: "revoke",
      project_id: "phantom-v21",
      grant_revision: rawRev,
    });

    expect(
      JSON.parse(
        serializeDispatchPolicyPayload({
          action: "mode",
          project_id: "phantom-v21",
          grant_revision: rawRev,
          mode: "automatic",
        }),
      ),
    ).toEqual({
      action: "mode",
      project_id: "phantom-v21",
      grant_revision: rawRev,
      mode: "automatic",
    });

    expect(
      JSON.parse(
        serializeDispatchPolicyPayload({
          action: "confirm",
          project_id: "phantom-v21",
          grant_revision: rawRev,
          task_ids: ["RV21-UI", "RV21-QA", "RV21-UI"],
        }),
      ),
    ).toEqual({
      action: "confirm",
      project_id: "phantom-v21",
      grant_revision: rawRev,
      task_ids: ["RV21-UI", "RV21-QA"],
    });

    expect(() =>
      serializeDispatchPolicyPayload({
        action: "revoke",
        project_id: "phantom-v21",
        grant_revision: "   ",
      }),
    ).toThrow("grant_revision is required");

    expect(() =>
      serializeDispatchPolicyPayload({
        action: "confirm",
        project_id: "phantom-v21",
        grant_revision: "grant-rev-001",
        task_ids: [],
      }),
    ).toThrow("Select at least one pending task");
  });

  it("POSTs action with grant_revision then reloads GET, and prompts + reloads on 403/409", async () => {
    const reloaded = makePolicy({
      mode: "automatic",
      grant_revision: "grant-rev-002",
    });
    const fetchMock = vi
      .fn<typeof fetch>()
      .mockResolvedValueOnce(new Response(null, { status: 204 }))
      .mockResolvedValueOnce(jsonResponse(reloaded));
    const client = createDispatchPolicyClient({ fetchImpl: fetchMock });

    const okResult = await runDispatchPolicyMutation(client, {
      action: "mode",
      project_id: "phantom-v21",
      grant_revision: "grant-rev-001",
      mode: "automatic",
    });

    expect(okResult).toEqual({ ok: true, policy: reloaded });
    expect(fetchMock).toHaveBeenCalledTimes(2);
    expect(fetchMock.mock.calls[0]?.[1]?.method).toBe("POST");
    expect(fetchMock.mock.calls[0]?.[1]?.body).toBe(
      JSON.stringify({
        action: "mode",
        project_id: "phantom-v21",
        grant_revision: "grant-rev-001",
        mode: "automatic",
      }),
    );
    expect(fetchMock.mock.calls[1]?.[1]?.method).toBe("GET");

    // 409 conflict: prompts user AND reloads latest policy from Hub
    const newerPolicy = makePolicy({
      grant_revision: "grant-rev-003",
      mode: "manual",
    });
    const conflictFetch = vi
      .fn<typeof fetch>()
      .mockResolvedValueOnce(
        jsonResponse({ error: "grant_revision mismatch" }, 409),
      )
      .mockResolvedValueOnce(jsonResponse(newerPolicy));
    const conflictResult = await runDispatchPolicyMutation(
      createDispatchPolicyClient({ fetchImpl: conflictFetch }),
      {
        action: "confirm",
        project_id: "phantom-v21",
        grant_revision: "grant-rev-001",
        task_ids: ["RV21-UI"],
      },
    );
    expect(conflictFetch).toHaveBeenCalledTimes(2);
    expect(conflictResult).toEqual({
      ok: false,
      unauthorized: false,
      reloadedPolicy: newerPolicy,
      error:
        "Policy revision conflict (grant_revision mismatch (HTTP 409)). Reloaded latest policy from Hub.",
      status: 409,
    });

    // 403 forbidden when grant changed: prompts AND reloads latest revoked policy
    const revokedPolicy = makePolicy({
      grant_revision: "grant-rev-004",
      revoked: true,
    });
    const forbiddenReloadFetch = vi
      .fn<typeof fetch>()
      .mockResolvedValueOnce(jsonResponse({ error: "grant revoked" }, 403))
      .mockResolvedValueOnce(jsonResponse(revokedPolicy));
    const forbiddenReloaded = await runDispatchPolicyMutation(
      createDispatchPolicyClient({ fetchImpl: forbiddenReloadFetch }),
      {
        action: "confirm",
        project_id: "phantom-v21",
        grant_revision: "grant-rev-001",
        task_ids: ["RV21-UI"],
      },
    );
    expect(forbiddenReloadFetch).toHaveBeenCalledTimes(2);
    expect(forbiddenReloaded).toEqual({
      ok: false,
      unauthorized: false,
      reloadedPolicy: revokedPolicy,
      error:
        "Policy action forbidden (grant revoked (HTTP 403)). Reloaded latest policy from Hub.",
      status: 403,
    });

    // 403 forbidden when admin session itself lost access: reloads GET -> 403 -> unauthorized lock
    const forbiddenUnauthFetch = vi
      .fn<typeof fetch>()
      .mockResolvedValueOnce(jsonResponse({ error: "admin required" }, 403))
      .mockResolvedValueOnce(jsonResponse({ error: "admin required" }, 403));
    const forbiddenLocked = await runDispatchPolicyMutation(
      createDispatchPolicyClient({ fetchImpl: forbiddenUnauthFetch }),
      {
        action: "revoke",
        project_id: "phantom-v21",
        grant_revision: "grant-rev-001",
      },
    );
    expect(forbiddenUnauthFetch).toHaveBeenCalledTimes(2);
    expect(forbiddenLocked).toEqual({
      ok: false,
      unauthorized: true,
      error:
        "Policy action forbidden (admin required (HTTP 403)). Reload failed: admin required (HTTP 403)",
      status: 403,
    });

    const reloadFailFetch = vi
      .fn<typeof fetch>()
      .mockResolvedValueOnce(new Response(null, { status: 200 }))
      .mockResolvedValueOnce(jsonResponse({ error: "hub restarting" }, 503));
    const reloadFailClient = createDispatchPolicyClient({
      fetchImpl: reloadFailFetch,
    });
    const failedReload = await runDispatchPolicyMutation(reloadFailClient, {
      action: "revoke",
      project_id: "phantom-v21",
      grant_revision: "grant-rev-001",
    });
    expect(failedReload).toEqual({
      ok: false,
      unauthorized: false,
      error: "hub restarting (HTTP 503)",
      status: 503,
    });

    const unauthFetch = vi
      .fn<typeof fetch>()
      .mockResolvedValueOnce(jsonResponse({ error: "session expired" }, 401));
    const unauthClient = createDispatchPolicyClient({
      fetchImpl: unauthFetch,
    });
    const unauth = await runDispatchPolicyMutation(unauthClient, {
      action: "confirm",
      project_id: "phantom-v21",
      grant_revision: "grant-rev-001",
      task_ids: ["RV21-UI"],
    });
    expect(unauth).toEqual({
      ok: false,
      unauthorized: true,
      error: "session expired (HTTP 401)",
      status: 401,
    });
  });
});

describe("dispatch policy grant evaluation and fixed-card guards", () => {
  it("evaluates unauthorized, active, exact-boundary expiry, revoked, and mode non-escalation", () => {
    const activeBatch = makePolicy({ mode: "batch" });

    expect(
      evaluateDispatchGrant(activeBatch, { authorized: false, nowMs: NOW_MS }),
    ).toMatchObject({
      status: "unauthorized",
      hasActiveGrant: false,
      canChangeMode: false,
      canConfirm: false,
      canRevoke: false,
    });

    expect(
      evaluateDispatchGrant(activeBatch, { authorized: true, nowMs: NOW_MS }),
    ).toMatchObject({
      status: "active",
      hasActiveGrant: true,
      canChangeMode: true,
      canConfirm: true,
      canRevoke: true,
      isExpired: false,
    });

    expect(
      evaluateDispatchGrant(makePolicy({ mode: "manual" }), {
        authorized: true,
        nowMs: NOW_MS,
      }),
    ).toMatchObject({
      status: "active",
      hasActiveGrant: true,
      canConfirm: false,
      canRevoke: true,
    });

    expect(
      evaluateDispatchGrant(
        makePolicy({ mode: "automatic", expires_at_ms: NOW_MS }),
        { authorized: true, nowMs: NOW_MS },
      ),
    ).toMatchObject({
      status: "expired",
      canChangeMode: false,
      hasActiveGrant: false,
      canConfirm: false,
      canRevoke: false,
      isExpired: true,
    });

    expect(
      evaluateDispatchGrant(makePolicy({ mode: "automatic", revoked: true }), {
        authorized: true,
        nowMs: NOW_MS,
      }),
    ).toMatchObject({
      status: "revoked",
      canChangeMode: false,
      hasActiveGrant: false,
      canConfirm: false,
      canRevoke: false,
    });

    expect(formatExpiryTimestamp(NOW_MS + 90 * 60_000, NOW_MS)).toEqual({
      absolute: "2026-12-30T13:30:00Z",
      relative: "1h 30m left",
    });
    expect(formatExpiryTimestamp(NOW_MS - 12 * 60_000, NOW_MS)).toEqual({
      absolute: "2026-12-30T11:48:00Z",
      relative: "Expired 12m ago",
    });
  });

  it("filters batch confirmation strictly to pending cards in the fixed grant", () => {
    const policy = makePolicy();
    expect(
      filterSelectableTaskIds(policy, [
        "RV21-POLICY", // already dispatched
        "RV21-UI",
        "INJECTED-NEW-TASK", // outside fixed 5 cards
        "RV21-UI",
      ]),
    ).toEqual(["RV21-UI"]);

    expect(
      buildConfirmPayload(policy, ["RV21-POLICY", "INJECTED-NEW-TASK"]),
    ).toBeNull();
    expect(buildConfirmPayload(policy, ["RV21-UI", "RV21-QA"])).toEqual({
      action: "confirm",
      project_id: "phantom-v21",
      grant_revision: "grant-rev-001",
      task_ids: ["RV21-UI", "RV21-QA"],
    });
  });
});

describe("deriveTaskLifecycleStatus independent 4-stage projection", () => {
  const baseRoomTask: TaskView = {
    task_id: "RV21-UI",
    version: 3,
    workspace_id: "/opt/projects/phantomv1.5",
    creator: "admin/codex-pilot",
    goal: "UI",
    assignee: "node10/agy",
    verifier: "admin",
    participants: ["node10/agy"],
    scope: ["src/features/room"],
    forbidden: [],
    depends_on: [],
    acceptance: ["passes"],
    stage: "open",
    linked_messages: [],
    blocked_by_decisions: [],
    artifacts: [],
    deliveries: [],
    last_at: "2026-12-30T12:00:00Z",
  };

  it("keeps Created, Delivery, Claimed, and Verified independent across states", () => {
    expect(
      deriveTaskLifecycleStatus(null, { status: "pending" }),
    ).toMatchObject({
      created: { label: "Pending" },
      delivery: { label: "Not sent" },
      claimed: { label: "Unclaimed" },
      verified: { label: "Pending" },
    });

    expect(
      deriveTaskLifecycleStatus(null, { status: "dispatched" }),
    ).toMatchObject({
      created: { label: "Dispatched" },
      delivery: { label: "Awaiting sync" },
      claimed: { label: "Awaiting sync" },
      verified: { label: "Pending" },
    });

    expect(
      deriveTaskLifecycleStatus(null, {
        status: "dispatched",
        stage: "in_progress",
        delivery: "unknown",
      }),
    ).toMatchObject({
      created: { label: "Created", tone: "success" },
      delivery: { label: "Unknown", tone: "danger" },
      claimed: { label: "In progress", tone: "info" },
      verified: { label: "Pending", tone: "neutral" },
    });

    expect(
      deriveTaskLifecycleStatus(null, {
        status: "dispatched",
        stage: "done",
        delivery: "acked",
      }),
    ).toMatchObject({
      created: { label: "Created", tone: "success" },
      delivery: { label: "Acked", tone: "success" },
      claimed: { label: "Submitted", tone: "success" },
      verified: { label: "Accepted", tone: "success" },
    });

    const unknownDeliveryTask: TaskView = {
      ...baseRoomTask,
      stage: "open",
      deliveries: [
        {
          delivery_id: "d1",
          attempt: 1,
          recipient: "node10/agy",
          state: "unknown",
          events: ["registered", "unknown"],
          retry_count: 0,
          last_at: "2026-12-30T12:01:00Z",
        },
      ],
    };
    expect(deriveTaskLifecycleStatus(unknownDeliveryTask)).toMatchObject({
      created: { label: "Created", tone: "success" },
      delivery: { label: "Unknown", tone: "danger" },
      claimed: { label: "Unclaimed", tone: "neutral" },
      verified: { label: "Pending", tone: "neutral" },
    });

    const returnedAfterStartTask: TaskView = {
      ...baseRoomTask,
      stage: "in_progress",
      deliveries: [
        {
          delivery_id: "d1",
          attempt: 1,
          recipient: "node10/agy",
          state: "acked",
          events: ["registered", "acked"],
          retry_count: 0,
          last_at: "2026-12-30T12:02:00Z",
        },
      ],
      verification: {
        verdict: "return",
        verified_by: "admin",
        verified_at: "2026-12-30T12:05:00Z",
        evidence: ["missing narrow screen check"],
        reason: "Needs mobile wrap",
      },
    };
    expect(deriveTaskLifecycleStatus(returnedAfterStartTask)).toMatchObject({
      created: { label: "Created", tone: "success" },
      delivery: { label: "Acked", tone: "success" },
      claimed: { label: "In progress", tone: "info" },
      verified: { label: "Returned", tone: "danger" },
    });

    const acceptedTask: TaskView = {
      ...returnedAfterStartTask,
      stage: "done",
      submission: {
        submitted_by: "node10/agy",
        submitted_at: "2026-12-30T12:08:00Z",
        changes: ["RoomDispatchPolicyPanel.tsx"],
        artifacts: [],
        checks: ["vitest"],
        gaps: [],
      },
      verification: {
        verdict: "accept",
        verified_by: "admin",
        verified_at: "2026-12-30T12:10:00Z",
        evidence: ["verified"],
      },
    };
    expect(deriveTaskLifecycleStatus(acceptedTask)).toMatchObject({
      created: { label: "Created", tone: "success" },
      delivery: { label: "Acked", tone: "success" },
      claimed: { label: "Submitted", tone: "success" },
      verified: { label: "Accepted", tone: "success" },
    });
  });

  it("evaluates project-level grant modes and serializes discard and coordinator actions", () => {
    const projectPolicy = makePolicy({
      configured: true,
      grant_type: "project",
      mode: "automatic",
      expires_at_ms: null,
      coordinator: "",
      coordinators: ["admin/codex"],
    });
    expect(
      evaluateDispatchGrant(projectPolicy, { authorized: true }),
    ).toMatchObject({
      status: "active",
      label: "Automatic Active",
      hasActiveGrant: true,
      canChangeMode: true,
      canRevoke: true,
    });
    expect(
      evaluateDispatchGrant(
        { ...projectPolicy, mode: "batch" },
        { authorized: true },
      ),
    ).toMatchObject({
      status: "active",
      label: "Batch Confirm",
      hasActiveGrant: true,
      canConfirm: true,
    });
    expect(
      evaluateDispatchGrant(
        { ...projectPolicy, mode: "manual" },
        { authorized: true },
      ),
    ).toMatchObject({
      status: "manual",
      label: "Manual",
      hasActiveGrant: false,
      canChangeMode: true,
      canRevoke: false,
    });

    const discard = buildDiscardPayload(projectPolicy, [
      "RV21-UI",
      "RV21-POLICY",
    ]);
    expect(discard).toEqual({
      action: "discard",
      project_id: "phantom-v21",
      grant_revision: "grant-rev-001",
      task_ids: ["RV21-UI"],
    });
    if (!discard) throw new Error("expected discard payload");
    expect(JSON.parse(serializeDispatchPolicyPayload(discard))).toEqual(
      discard,
    );
    expect(
      JSON.parse(
        serializeDispatchPolicyPayload({
          action: "coordinator",
          project_id: "phantom-v21",
          grant_revision: "grant-rev-001",
          coordinator: "admin/codex",
        }),
      ),
    ).toEqual({
      action: "coordinator",
      project_id: "phantom-v21",
      grant_revision: "grant-rev-001",
      coordinator: "admin/codex",
    });
  });
});
