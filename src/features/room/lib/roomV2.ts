export type RoomV2Feature =
  | "task.v2"
  | "decision.v2"
  | "artifact.sha256"
  | "terminal.inject";

export const CLIENT_V2_FEATURES: readonly RoomV2Feature[] = [
  "task.v2",
  "decision.v2",
  "artifact.sha256",
  "terminal.inject",
];

export type PrincipalKind = "human" | "device" | "agent" | "external_bot";

export type RoomV2Scope =
  | "chat"
  | "task:write"
  | "task:verify"
  | "decision:approve";

export type PrincipalV2 = {
  principal_id: string;
  kind: PrincipalKind;
  scopes: RoomV2Scope[];
  device_id?: string;
  peer?: string;
  bound_human?: string;
};

export type RoomV2Hello = {
  v: 2;
  kind: "hello";
  room_id: string;
  features: string[];
};

export type RoomV2Sync = {
  v: 2;
  kind: "sync";
  room_id: string;
  after: number;
};

export type RoomV2Result =
  | "ok"
  | "replay"
  | "idempotency_conflict"
  | "version_conflict"
  | "revision_conflict"
  | "already_resolved"
  | "reconcile_required"
  | "forbidden"
  | "unsupported"
  | "invalid"
  | "blocked"
  | "cancelled"
  | "closed"
  | "retry_limit"
  | "baseline_mismatch"
  | "audit_only"
  | "projection_only"
  | "remind_only";

export type RoomV2CommandKind =
  | "task.create"
  | "task.reassign"
  | "task.cancel"
  | "task.set_verifier"
  | "task.verify"
  | "task.link_message"
  | "task.resume"
  | "context.changed"
  | "collaboration.reveal"
  | "collaboration.arbitrate"
  | "delivery.retry"
  | "delivery.reconcile"
  | "decision.open"
  | "decision.revise"
  | "decision.resolve";

export type RoomV2Command = {
  v: 2;
  room_id: string;
  task_id: string;
  request_id: string;
  expected_version?: number;
  kind: RoomV2CommandKind;
  data: Record<string, unknown>;
};

export type RoomV2EventKind =
  | "task.created"
  | "task.reassigned"
  | "task.cancelled"
  | "task.verifier_set"
  | "task.accepted"
  | "task.returned"
  | "task.message_linked"
  | "task.paused"
  | "task.resumed"
  | "shard.reported"
  | "collaboration.revealed"
  | "collaboration.arbitrated"
  | "registered"
  | "peer_stored"
  | "artifact_verified"
  | "artifact_failed"
  | "injection_intent"
  | "injected"
  | "unknown"
  | "acked"
  | "retry_scheduled"
  | "started"
  | "submitted"
  | "decision.opened"
  | "decision.revised"
  | "decision.resolved";

export type RoomV2Event = {
  v: 2;
  room_id: string;
  seq: number;
  event_id: string;
  at: string;
  actor_id: string;
  task_id: string;
  version: number;
  kind: RoomV2EventKind;
  delivery_id?: string;
  attempt?: number;
  recipient?: string;
  data: Record<string, unknown>;
};

export type RoomV2WriteResponse = {
  v: 2;
  room_id: string;
  task_id: string;
  request_id?: string;
  event_id?: string;
  result: RoomV2Result;
  version?: number;
  revision?: number;
};

export type TaskBusinessStage =
  | "open"
  | "in_progress"
  | "in_review"
  | "done"
  | "cancelled";

export type DeliveryStage =
  | "registered"
  | "peer_stored"
  | "injected"
  | "acked"
  | "unknown";

export type DecisionCategory =
  | "scope"
  | "prototype"
  | "policy"
  | "first_run"
  | "final_acceptance";

export type TaskArtifact = {
  ref: string;
  sha256: string;
  bytes: number;
  required: boolean;
  verified?: boolean;
  error?: string;
};

export type DeliveryView = {
  delivery_id: string;
  attempt: number;
  recipient: string;
  state: DeliveryStage;
  events: RoomV2EventKind[];
  artifact_error?: string;
  evidence?: string;
  retry_count: number;
  last_at: string;
};

export type SourceMessageRef = {
  epoch: string;
  seq: number;
};

export type ContextRefKind =
  | "requirement"
  | "prototype"
  | "dictionary"
  | "contract"
  | "acceptance"
  | "decision";

export type ContextRef = {
  kind: ContextRefKind;
  repo: string;
  path: string;
  rev: string;
};

export type ContextDiff = {
  kind: string;
  repo: string;
  path: string;
  from_rev?: string;
  to_rev: string;
};

export type CollaborationMode =
  | "solo"
  | "blind_review"
  | "sharded"
  | "unified_arbiter";

export type ShardSpec = {
  shard_id: string;
  input_scope: string;
};

export type ShardReportView = {
  shard_id: string;
  input: string;
  command: string;
  exit_code: number;
  summary: string;
  reported_by?: string;
  reported_at?: string;
};

export type ArbiterCandidate = {
  candidate_id: string;
  task_id?: string;
  rev: string;
  summary: string;
};

export type CollaborationView = {
  mode: CollaborationMode;
  worktree_id?: string;
  blind_group?: string;
  reviewers?: string[];
  revealed?: boolean;
  shards?: ShardSpec[];
  arbiter?: string;
  candidates?: ArbiterCandidate[];
};

export type ArbitrationView = {
  arbiter: string;
  selected_candidate: string;
  cited_candidates: string[];
  missing_evidence: string[];
  rationale: string;
  arbitrated_at?: string;
};

export type AvailabilityStatus =
  | "online"
  | "busy"
  | "waiting_confirmation"
  | "quota_exhausted"
  | "offline"
  | "unknown";

export type QuotaStatus = "available" | "low" | "exhausted" | "unknown";

export type AgentTelemetryView = {
  principal_id: string;
  peer: string;
  availability: AvailabilityStatus;
  quota: QuotaStatus;
  remaining_pct?: number;
  reset_at?: string;
  source: string;
  observed_at: string;
  ttl_secs: number;
  active_tasks: number;
  stale: boolean;
};

export type ScheduleCandidateView = {
  principal_id: string;
  peer: string;
  rank: number;
  availability: AvailabilityStatus;
  quota: QuotaStatus;
  remaining_pct?: number;
  reset_at?: string;
  source: string;
  observed_at: string;
  stale: boolean;
  active_tasks: number;
  reason: string;
};

export type ExcludedCandidateView = {
  principal_id: string;
  peer: string;
  reason: string;
  availability: AvailabilityStatus;
  quota: QuotaStatus;
  stale: boolean;
};

export type ScheduleRecommendationView = {
  task_id: string;
  current_assignee: string;
  reassign_allowed: boolean;
  blocked_reason?: string;
  candidates: ScheduleCandidateView[];
  excluded: ExcludedCandidateView[];
};

export type TaskSubmission = {
  submitted_by: string;
  submitted_at: string;
  commit?: string;
  changes: string[];
  artifacts: string[];
  checks: string[];
  gaps: string[];
};

export type TaskVerification = {
  verdict: "accept" | "return";
  verified_by: string;
  verified_at: string;
  evidence: string[];
  reason?: string;
};

export type TaskView = {
  task_id: string;
  version: number;
  workspace_id: string;
  creator?: string;
  goal: string;
  assignee: string;
  verifier?: string;
  participants: string[];
  scope: string[];
  forbidden: string[];
  depends_on: string[];
  acceptance: string[];
  repo?: string;
  baseline?: string;
  stage: TaskBusinessStage;
  source_message?: SourceMessageRef;
  linked_messages: SourceMessageRef[];
  submission?: TaskSubmission;
  verification?: TaskVerification;
  return_reason?: string;
  cancel_reason?: string;
  blocked_by_decisions: string[];
  artifacts: TaskArtifact[];
  deliveries: DeliveryView[];
  context_refs?: ContextRef[];
  paused?: boolean;
  pause_reason?: string;
  context_diffs?: ContextDiff[];
  paused_via_dependencies?: string[];
  collaboration?: CollaborationView;
  shard_reports?: Record<string, ShardReportView>;
  arbitration?: ArbitrationView;
  last_at: string;
};

export type DecisionChoice = {
  choice_id: string;
  label: string;
  impact: string;
};

export type DecisionView = {
  decision_id: string;
  task_id: string;
  category: DecisionCategory;
  subject_ref: string;
  revision: number;
  background: string;
  choices: DecisionChoice[];
  recommended: string;
  rationale: string;
  evidence: string[];
  approvers: string[];
  blocks: string[];
  no_action: string;
  deadline?: string;
  status: "pending" | "resolved";
  resolved_by?: string;
  resolved_choice?: string;
  resolved_reason?: string;
  resolved_at?: string;
  stale_approval_invalidated: boolean;
  last_at: string;
};

export type RoomV2Projection = {
  room_id: string;
  lastSeq: number;
  seenEventIds: string[];
  tasks: Record<string, TaskView>;
  decisions: Record<string, DecisionView>;
  metrics: {
    registrations: number;
    injections: number;
    fetches: number;
    decisionsRecorded: number;
  };
};

export function negotiateFeatures(
  local: readonly string[],
  remote: readonly string[],
): RoomV2Feature[] {
  const remoteSet = new Set(remote);
  const common = local.filter((f): f is RoomV2Feature => remoteSet.has(f));
  const hasTask = common.includes("task.v2");
  return hasTask ? common : common.filter((f) => f !== "decision.v2");
}

export function createRoomV2Projection(roomId: string): RoomV2Projection {
  return {
    room_id: roomId,
    lastSeq: 0,
    seenEventIds: [],
    tasks: {},
    decisions: {},
    metrics: {
      registrations: 0,
      injections: 0,
      fetches: 0,
      decisionsRecorded: 0,
    },
  };
}

export function canManualResendDelivery(delivery: DeliveryView): boolean {
  if (delivery.state === "unknown" || delivery.state === "acked") {
    return false;
  }
  return delivery.state === "registered";
}

export function canApproveDecision(
  principal: PrincipalV2 | null,
  decision: DecisionView,
): { allowed: boolean; reason?: string } {
  if (!principal) {
    return { allowed: false, reason: "Unauthenticated principal" };
  }
  if (principal.kind !== "human") {
    return {
      allowed: false,
      reason: "Device and agent credentials cannot approve human decisions",
    };
  }
  if (principal.device_id || principal.peer) {
    return {
      allowed: false,
      reason: "Device or peer proxy cannot approve on behalf of a human",
    };
  }
  if (!principal.scopes.includes("decision:approve")) {
    return { allowed: false, reason: "Missing decision:approve scope" };
  }
  if (!decision.approvers.includes(principal.principal_id)) {
    return { allowed: false, reason: "Not listed in approvers" };
  }
  return { allowed: true };
}

export function canOpenDecision(
  principal: PrincipalV2 | null,
  task: TaskView,
): { allowed: boolean; reason?: string } {
  if (!principal) {
    return { allowed: false, reason: "Unauthenticated principal" };
  }
  if (!principal.scopes.includes("task:write")) {
    return { allowed: false, reason: "Missing task:write scope" };
  }
  if (task.stage === "done" || task.stage === "cancelled") {
    return { allowed: false, reason: "Task is closed" };
  }
  const actorId = principal.bound_human ?? principal.principal_id;
  if (task.creator && task.creator !== actorId && task.assignee !== actorId) {
    return {
      allowed: false,
      reason: "Only task creator or owner can propose decisions",
    };
  }
  return { allowed: true };
}

export function canSetVerifier(
  principal: PrincipalV2 | null,
  task: TaskView,
): { allowed: boolean; reason?: string } {
  if (!principal) {
    return { allowed: false, reason: "Unauthenticated principal" };
  }
  if (!principal.scopes.includes("task:write")) {
    return { allowed: false, reason: "Missing task:write scope" };
  }
  if (task.stage === "done" || task.stage === "cancelled") {
    return { allowed: false, reason: "Task is closed" };
  }
  const actorId = principal.bound_human ?? principal.principal_id;
  if (!task.creator || task.creator !== actorId) {
    return { allowed: false, reason: "Only task creator can set verifier" };
  }
  return { allowed: true };
}

export function canVerifyTask(
  principal: PrincipalV2 | null,
  task: TaskView,
): { allowed: boolean; reason?: string } {
  if (!principal) {
    return { allowed: false, reason: "Unauthenticated principal" };
  }
  if (principal.kind === "device") {
    return {
      allowed: false,
      reason: "Device credentials cannot perform independent verification",
    };
  }
  if (principal.kind === "human" && (principal.device_id || principal.peer)) {
    return {
      allowed: false,
      reason: "Device or peer proxy cannot verify on behalf of a human",
    };
  }
  if (!principal.scopes.includes("task:verify")) {
    return { allowed: false, reason: "Missing task:verify scope" };
  }
  if (!task.verifier) {
    return { allowed: false, reason: "No independent verifier assigned" };
  }
  const actorId = principal.principal_id;
  if (task.verifier !== actorId) {
    return {
      allowed: false,
      reason: `Assigned verifier is ${task.verifier}`,
    };
  }
  if (
    task.assignee === actorId ||
    task.participants.includes(actorId) ||
    task.submission?.submitted_by === actorId
  ) {
    return {
      allowed: false,
      reason: "Self-verification is forbidden for task executors",
    };
  }
  if (task.stage !== "in_review") {
    return { allowed: false, reason: "Task is not in review" };
  }
  if (task.paused) {
    return {
      allowed: false,
      reason: "Task is paused pending context change review",
    };
  }
  if (task.blocked_by_decisions.length > 0) {
    return {
      allowed: false,
      reason: `Blocked by decisions: ${task.blocked_by_decisions.join(", ")}`,
    };
  }
  return { allowed: true };
}

export function canResumeTask(
  principal: PrincipalV2 | null,
  task: TaskView,
): { allowed: boolean; reason?: string } {
  if (!principal) {
    return { allowed: false, reason: "Unauthenticated principal" };
  }
  if (principal.kind !== "human" || principal.device_id || principal.peer) {
    return {
      allowed: false,
      reason: "Only direct Hub human lead can resume a paused task",
    };
  }
  if (!principal.scopes.includes("task:write")) {
    return { allowed: false, reason: "Missing task:write scope" };
  }
  if (!task.paused) {
    return { allowed: false, reason: "Task is not paused" };
  }
  if (
    task.creator !== principal.principal_id &&
    task.assignee !== principal.principal_id
  ) {
    return { allowed: false, reason: "Only creator or owner can resume task" };
  }
  if (task.blocked_by_decisions.length > 0) {
    return {
      allowed: false,
      reason: `Re-approve invalidated decisions first: ${task.blocked_by_decisions.join(", ")}`,
    };
  }
  return { allowed: true };
}

export function canRevealBlindReview(
  principal: PrincipalV2 | null,
  task: TaskView,
): { allowed: boolean; reason?: string } {
  if (!principal) {
    return { allowed: false, reason: "Unauthenticated principal" };
  }
  if (task.collaboration?.mode !== "blind_review") {
    return { allowed: false, reason: "Not a blind review task" };
  }
  if (task.collaboration.revealed) {
    return { allowed: false, reason: "Authors already revealed" };
  }
  if (
    !principal.scopes.includes("task:write") ||
    task.creator !== principal.principal_id
  ) {
    return { allowed: false, reason: "Only task creator can reveal authors" };
  }
  return { allowed: true };
}

export function canArbitrateTask(
  principal: PrincipalV2 | null,
  task: TaskView,
): { allowed: boolean; reason?: string } {
  if (!principal) {
    return { allowed: false, reason: "Unauthenticated principal" };
  }
  if (task.collaboration?.mode !== "unified_arbiter") {
    return { allowed: false, reason: "Not a unified arbiter task" };
  }
  if (principal.kind !== "human" || principal.device_id || principal.peer) {
    return {
      allowed: false,
      reason: "Device, agent, or peer proxy cannot arbitrate",
    };
  }
  if (
    !principal.scopes.includes("decision:approve") &&
    !principal.scopes.includes("task:verify")
  ) {
    return {
      allowed: false,
      reason: "Missing decision:approve or task:verify scope",
    };
  }
  if (task.collaboration.arbiter !== principal.principal_id) {
    return {
      allowed: false,
      reason: `Assigned arbiter is ${task.collaboration.arbiter ?? "unset"}`,
    };
  }
  if (task.paused) {
    return { allowed: false, reason: "Task is paused pending context review" };
  }
  return { allowed: true };
}

export function canReassignTask(
  principal: PrincipalV2 | null,
  task: TaskView,
): { allowed: boolean; reason?: string } {
  if (!principal) {
    return { allowed: false, reason: "Unauthenticated principal" };
  }
  if (!principal.scopes.includes("task:write")) {
    return { allowed: false, reason: "Missing task:write scope" };
  }
  if (task.stage !== "open") {
    return { allowed: false, reason: "Only open tasks can be reassigned" };
  }
  const latest = task.deliveries[task.deliveries.length - 1];
  if (latest && latest.state !== "registered") {
    return {
      allowed: false,
      reason: `Reconcile required before reassigning (delivery: ${latest.state})`,
    };
  }
  const actorId = principal.bound_human ?? principal.principal_id;
  if (task.creator && task.creator !== actorId && task.assignee !== actorId) {
    return { allowed: false, reason: "Only creator or owner can reassign" };
  }
  return { allowed: true };
}

export function isRoomV2WriteOk(
  res: RoomV2WriteResponse | null | undefined,
): boolean {
  return Boolean(res && (res.result === "ok" || res.result === "replay"));
}

export function formatRoomV2Error(
  result: RoomV2Result | null | undefined,
  fallback = "Request failed",
): string {
  switch (result) {
    case "version_conflict":
      return "Version conflict: task changed on Hub. Synced latest state; review and retry.";
    case "revision_conflict":
      return "Revision conflict: item was revised. Synced latest state; review and retry.";
    case "forbidden":
      return "Permission denied by Hub.";
    case "unsupported":
      return "Unsupported target or capability (check assignee/verifier v2 capability).";
    case "invalid":
      return "Invalid request fields (check required fields and verifier != assignee).";
    case "blocked":
      return "Action blocked: task must be in review with no pending blocking decisions.";
    case "already_resolved":
      return "Already resolved by another participant.";
    case "idempotency_conflict":
      return "Idempotency conflict: request ID reused with different payload.";
    case "reconcile_required":
      return "Reconcile required before retrying delivery.";
    case "cancelled":
      return "Task is cancelled.";
    case "closed":
      return "Task is already done.";
    default:
      return result ? `Hub returned: ${result}` : fallback;
  }
}

function asSourceMessageRef(value: unknown): SourceMessageRef | undefined {
  if (!value || typeof value !== "object") return undefined;
  const rec = value as Record<string, unknown>;
  if (
    typeof rec.epoch === "string" &&
    rec.epoch.trim().length > 0 &&
    typeof rec.seq === "number" &&
    Number.isInteger(rec.seq) &&
    rec.seq >= 0
  ) {
    return { epoch: rec.epoch, seq: rec.seq };
  }
  return undefined;
}

export function sourceMessageKey(ref: SourceMessageRef): string {
  return `${ref.epoch}:${ref.seq}`;
}

export function isMessageLinkedToTask(
  task: TaskView,
  ref: SourceMessageRef,
): boolean {
  const key = sourceMessageKey(ref);
  return task.linked_messages.some((m) => sourceMessageKey(m) === key);
}

export function findTasksForMessage(
  projection: RoomV2Projection,
  epoch: string | null | undefined,
  seq: number,
): TaskView[] {
  if (!epoch) return [];
  const key = `${epoch}:${seq}`;
  return Object.values(projection.tasks).filter((task) =>
    task.linked_messages.some((m) => sourceMessageKey(m) === key),
  );
}

export function canLinkMessageToTask(
  principal: PrincipalV2 | null,
  task: TaskView,
  ref: SourceMessageRef,
): { allowed: boolean; reason?: string } {
  if (!principal) {
    return { allowed: false, reason: "Unauthenticated principal" };
  }
  if (!principal.scopes.includes("task:write")) {
    return { allowed: false, reason: "Missing task:write scope" };
  }
  if (task.stage === "done" || task.stage === "cancelled") {
    return { allowed: false, reason: "Task is closed" };
  }
  if (isMessageLinkedToTask(task, ref)) {
    return { allowed: false, reason: "Message already linked to this task" };
  }
  return { allowed: true };
}

function asStringArray(value: unknown): string[] {
  return Array.isArray(value)
    ? value.filter((x): x is string => typeof x === "string")
    : [];
}

function asDisplayList(value: unknown): string[] {
  if (!Array.isArray(value)) return [];
  return value
    .map((item) => {
      if (typeof item === "string") return item;
      if (item && typeof item === "object") {
        const rec = item as Record<string, unknown>;
        if (typeof rec.ref === "string") return rec.ref;
        if (typeof rec.name === "string") return rec.name;
        return JSON.stringify(item);
      }
      return String(item);
    })
    .filter((s) => s.trim().length > 0);
}

export function formatCheckEntry(item: unknown): string {
  let obj: Record<string, unknown> | null = null;
  if (typeof item === "string") {
    const trimmed = item.trim();
    if (!trimmed) return "";
    if (trimmed.startsWith("{") && trimmed.endsWith("}")) {
      try {
        const parsed: unknown = JSON.parse(trimmed);
        if (parsed && typeof parsed === "object" && !Array.isArray(parsed)) {
          obj = parsed as Record<string, unknown>;
        }
      } catch {
        return trimmed;
      }
    } else {
      return trimmed;
    }
  } else if (item && typeof item === "object" && !Array.isArray(item)) {
    obj = item as Record<string, unknown>;
  }
  if (!obj) return String(item ?? "").trim();

  const cmd =
    typeof obj.command === "string"
      ? obj.command
      : typeof obj.name === "string"
        ? obj.name
        : typeof obj.ref === "string"
          ? obj.ref
          : "";
  const parts: string[] = [];
  const exit =
    typeof obj.exit === "number"
      ? obj.exit
      : typeof obj.exit_code === "number"
        ? obj.exit_code
        : undefined;
  if (exit !== undefined) parts.push(`exit ${exit}`);
  if (typeof obj.passed === "number") parts.push(`${obj.passed} passed`);
  if (typeof obj.failed === "number" && obj.failed > 0) {
    parts.push(`${obj.failed} failed`);
  }
  if (typeof obj.summary === "string" && obj.summary.trim()) {
    parts.push(obj.summary.trim());
  }
  if (cmd && parts.length > 0) return `${cmd} (${parts.join(", ")})`;
  if (cmd) return cmd;
  if (parts.length > 0) return parts.join(", ");
  return JSON.stringify(obj);
}

export function shortenDeliveryId(id: string): string {
  return id.length > 10 ? id.slice(0, 8) : id;
}

export function pickDefaultAssignee(
  assignees: readonly string[],
  telemetry: readonly AgentTelemetryView[] = [],
  currentUser?: string | null,
): string {
  if (assignees.length === 0) return "";
  const byId = new Map(telemetry.map((t) => [t.principal_id, t]));
  const isAvailable = (id: string) => {
    const t = byId.get(id);
    if (!t) return true;
    return (
      t.availability !== "offline" &&
      t.availability !== "quota_exhausted" &&
      t.quota !== "exhausted"
    );
  };
  const ownerPrefix = currentUser ? `${currentUser}/` : null;
  if (ownerPrefix) {
    const owned = assignees.find(
      (id) => id.startsWith(ownerPrefix) && isAvailable(id),
    );
    if (owned) return owned;
  }
  const reported = assignees.find((id) => {
    const t = byId.get(id);
    return t && !t.stale && t.source !== "peer_roster" && isAvailable(id);
  });
  if (reported) return reported;
  return "";
}

export type TelemetryBadgeInfo = {
  quotaLabel?: string;
  quotaTone?: "ok" | "low" | "exhausted";
  tooltip: string;
};

export function formatTelemetryBadge(
  t: AgentTelemetryView | undefined,
): TelemetryBadgeInfo {
  if (!t) {
    return { tooltip: "quota: unknown" };
  }
  const meta = [
    `source: ${t.source}`,
    `observed: ${t.observed_at}`,
    t.reset_at ? `reset: ${t.reset_at}` : null,
    t.active_tasks > 0 ? `active: ${t.active_tasks}` : null,
  ]
    .filter(Boolean)
    .join(" | ");
  if (t.stale || t.quota === "unknown") {
    return {
      tooltip: `quota: unknown${t.stale ? " (stale)" : ""} | ${meta}`,
    };
  }
  if (t.quota === "exhausted" || t.availability === "quota_exhausted") {
    return {
      quotaLabel: "0%",
      quotaTone: "exhausted",
      tooltip: `quota: exhausted | ${meta}`,
    };
  }
  if (t.quota === "low") {
    return {
      quotaLabel:
        typeof t.remaining_pct === "number" ? `${t.remaining_pct}%` : "low",
      quotaTone: "low",
      tooltip: `quota: low | ${meta}`,
    };
  }
  return {
    quotaLabel:
      typeof t.remaining_pct === "number" ? `${t.remaining_pct}%` : "ok",
    quotaTone: "ok",
    tooltip: `quota: available | ${meta}`,
  };
}

function asString(value: unknown, fallback = ""): string {
  return typeof value === "string" ? value : fallback;
}

function asArtifacts(value: unknown): TaskArtifact[] {
  if (!Array.isArray(value)) return [];
  return value
    .filter((item): item is Record<string, unknown> =>
      Boolean(item && typeof item === "object"),
    )
    .map((item) => ({
      ref: asString(item.ref),
      sha256: asString(item.sha256),
      bytes: typeof item.bytes === "number" ? item.bytes : 0,
      required: Boolean(item.required),
    }));
}

function asChoices(value: unknown): DecisionChoice[] {
  if (!Array.isArray(value)) return [];
  return value
    .filter((item): item is Record<string, unknown> =>
      Boolean(item && typeof item === "object"),
    )
    .map((item) => ({
      choice_id: asString(item.choice_id),
      label: asString(item.label),
      impact: asString(item.impact),
    }));
}

function asContextRefs(value: unknown): ContextRef[] | undefined {
  if (!Array.isArray(value) || value.length === 0) return undefined;
  const out: ContextRef[] = [];
  for (const item of value) {
    if (!item || typeof item !== "object") continue;
    const rec = item as Record<string, unknown>;
    const kind = asString(rec.kind);
    const repo = asString(rec.repo);
    const path = asString(rec.path);
    const rev = asString(rec.rev);
    if (kind && repo && path && rev) {
      out.push({ kind: kind as ContextRefKind, repo, path, rev });
    }
  }
  return out.length > 0 ? out : undefined;
}

function asContextDiffs(value: unknown): ContextDiff[] {
  if (!Array.isArray(value)) return [];
  const out: ContextDiff[] = [];
  for (const item of value) {
    if (!item || typeof item !== "object") continue;
    const rec = item as Record<string, unknown>;
    const path = asString(rec.path);
    const toRev = asString(rec.to_rev);
    if (path && toRev) {
      out.push({
        kind: asString(rec.kind, "contract"),
        repo: asString(rec.repo),
        path,
        from_rev: typeof rec.from_rev === "string" ? rec.from_rev : undefined,
        to_rev: toRev,
      });
    }
  }
  return out;
}

function asCollaboration(value: unknown): CollaborationView | undefined {
  if (!value || typeof value !== "object") return undefined;
  const rec = value as Record<string, unknown>;
  const mode = asString(rec.mode);
  if (
    mode !== "solo" &&
    mode !== "blind_review" &&
    mode !== "sharded" &&
    mode !== "unified_arbiter"
  ) {
    return undefined;
  }
  const shards = Array.isArray(rec.shards)
    ? rec.shards
        .filter((s): s is Record<string, unknown> =>
          Boolean(s && typeof s === "object"),
        )
        .map((s) => ({
          shard_id: asString(s.shard_id),
          input_scope: asString(s.input_scope),
        }))
        .filter((s) => s.shard_id && s.input_scope)
    : undefined;
  const candidates = Array.isArray(rec.candidates)
    ? rec.candidates
        .filter((c): c is Record<string, unknown> =>
          Boolean(c && typeof c === "object"),
        )
        .map((c) => ({
          candidate_id: asString(c.candidate_id),
          task_id: typeof c.task_id === "string" ? c.task_id : undefined,
          rev: asString(c.rev),
          summary: asString(c.summary),
        }))
        .filter((c) => c.candidate_id)
    : undefined;
  return {
    mode,
    worktree_id:
      typeof rec.worktree_id === "string" ? rec.worktree_id : undefined,
    blind_group:
      typeof rec.blind_group === "string" ? rec.blind_group : undefined,
    reviewers: Array.isArray(rec.reviewers)
      ? asStringArray(rec.reviewers)
      : undefined,
    revealed: typeof rec.revealed === "boolean" ? rec.revealed : undefined,
    shards,
    arbiter: typeof rec.arbiter === "string" ? rec.arbiter : undefined,
    candidates,
  };
}

function ensureTask(
  tasks: Record<string, TaskView>,
  taskId: string,
  at: string,
): TaskView {
  const existing = tasks[taskId];
  if (existing)
    return {
      ...existing,
      participants: [...existing.participants],
      linked_messages: existing.linked_messages.map((m) => ({ ...m })),
      deliveries: existing.deliveries.map((d) => ({
        ...d,
        events: [...d.events],
      })),
      artifacts: existing.artifacts.map((a) => ({ ...a })),
      blocked_by_decisions: [...existing.blocked_by_decisions],
      context_refs: existing.context_refs?.map((c) => ({ ...c })),
      context_diffs: existing.context_diffs?.map((d) => ({ ...d })),
      paused_via_dependencies: existing.paused_via_dependencies
        ? [...existing.paused_via_dependencies]
        : undefined,
      collaboration: existing.collaboration
        ? { ...existing.collaboration }
        : undefined,
      shard_reports: existing.shard_reports
        ? { ...existing.shard_reports }
        : undefined,
    };
  return {
    task_id: taskId,
    version: 0,
    workspace_id: "",
    goal: taskId,
    assignee: "",
    participants: [],
    scope: [],
    forbidden: [],
    depends_on: [],
    acceptance: [],
    stage: "open",
    linked_messages: [],
    blocked_by_decisions: [],
    artifacts: [],
    deliveries: [],
    last_at: at,
  };
}

function upsertDelivery(task: TaskView, event: RoomV2Event): DeliveryView {
  const deliveryId =
    event.delivery_id ?? `d-${event.task_id}-${event.attempt ?? 1}`;
  const idx = task.deliveries.findIndex((d) => d.delivery_id === deliveryId);
  if (idx >= 0) {
    return task.deliveries[idx];
  }
  const created: DeliveryView = {
    delivery_id: deliveryId,
    attempt: event.attempt ?? 1,
    recipient: event.recipient ?? task.assignee,
    state: "registered",
    events: [],
    retry_count: 0,
    last_at: event.at,
  };
  task.deliveries.push(created);
  return created;
}

export function applyRoomV2Event(
  state: RoomV2Projection,
  event: RoomV2Event,
): RoomV2Projection {
  if (state.seenEventIds.includes(event.event_id)) {
    return state;
  }

  const tasks = { ...state.tasks };
  const decisions = { ...state.decisions };
  const metrics = { ...state.metrics };
  const task = ensureTask(tasks, event.task_id, event.at);
  task.version = Math.max(task.version, event.version);
  task.last_at = event.at;

  const data = event.data ?? {};

  switch (event.kind) {
    case "task.created":
      task.creator = event.actor_id;
      task.workspace_id = asString(data.workspace_id);
      task.goal = asString(data.goal, task.goal);
      task.assignee = asString(data.assignee);
      if (task.assignee && !task.participants.includes(task.assignee)) {
        task.participants.push(task.assignee);
      }
      task.verifier =
        typeof data.verifier === "string" ? data.verifier : undefined;
      task.scope = asStringArray(data.scope);
      task.forbidden = asStringArray(data.forbidden);
      task.depends_on = asStringArray(data.depends_on);
      task.acceptance = asStringArray(data.acceptance);
      task.repo = typeof data.repo === "string" ? data.repo : undefined;
      task.baseline =
        typeof data.baseline === "string" ? data.baseline : undefined;
      task.artifacts = asArtifacts(data.artifacts);
      task.context_refs = asContextRefs(data.context_refs);
      task.collaboration = asCollaboration(data.collaboration);
      task.stage = "open";
      {
        const src = asSourceMessageRef(data.source_message);
        if (src) {
          task.source_message = src;
          if (!isMessageLinkedToTask(task, src)) {
            task.linked_messages.push(src);
          }
        }
      }
      break;

    case "task.message_linked": {
      const src = asSourceMessageRef(data.source_message);
      if (src) {
        if (!task.source_message) {
          task.source_message = src;
        }
        if (!isMessageLinkedToTask(task, src)) {
          task.linked_messages.push(src);
        }
      }
      break;
    }

    case "task.reassigned":
      task.assignee = asString(data.assignee, task.assignee);
      if (task.assignee && !task.participants.includes(task.assignee)) {
        task.participants.push(task.assignee);
      }
      break;

    case "task.verifier_set":
      task.verifier =
        typeof data.verifier === "string" ? data.verifier : task.verifier;
      break;

    case "task.cancelled":
      task.stage = "cancelled";
      task.cancel_reason = asString(data.reason);
      break;

    case "task.paused":
      task.paused = true;
      task.pause_reason = asString(data.reason, "Context changed");
      task.context_diffs = asContextDiffs(data.changes);
      task.paused_via_dependencies = asStringArray(data.via_dependencies);
      break;

    case "task.resumed":
      task.paused = false;
      task.pause_reason = undefined;
      task.context_diffs = undefined;
      task.paused_via_dependencies = undefined;
      {
        const nextRefs = asContextRefs(data.context_refs);
        if (nextRefs) {
          task.context_refs = nextRefs;
        }
      }
      break;

    case "shard.reported": {
      const sid = asString(data.shard_id);
      if (sid) {
        const reports = { ...(task.shard_reports ?? {}) };
        reports[sid] = {
          shard_id: sid,
          input: asString(data.input),
          command: asString(data.command),
          exit_code: typeof data.exit_code === "number" ? data.exit_code : 0,
          summary: asString(data.summary),
          reported_by: event.actor_id,
          reported_at: event.at,
        };
        task.shard_reports = reports;
      }
      break;
    }

    case "collaboration.revealed":
      task.collaboration = {
        ...(task.collaboration ?? { mode: "blind_review" }),
        revealed: true,
      };
      break;

    case "collaboration.arbitrated":
      task.arbitration = {
        arbiter: event.actor_id,
        selected_candidate: asString(data.selected_candidate),
        cited_candidates: asStringArray(data.cited_candidates),
        missing_evidence: asStringArray(data.missing_evidence),
        rationale: asString(data.rationale),
        arbitrated_at: event.at,
      };
      break;

    case "registered": {
      const delivery = upsertDelivery(task, event);
      if (
        delivery.recipient &&
        !task.participants.includes(delivery.recipient)
      ) {
        task.participants.push(delivery.recipient);
      }
      delivery.state = "registered";
      delivery.events.push("registered");
      delivery.last_at = event.at;
      metrics.registrations += 1;
      break;
    }

    case "peer_stored": {
      const delivery = upsertDelivery(task, event);
      delivery.state = "peer_stored";
      delivery.events.push("peer_stored");
      delivery.last_at = event.at;
      break;
    }

    case "artifact_failed": {
      const delivery = upsertDelivery(task, event);
      delivery.events.push("artifact_failed");
      delivery.artifact_error = asString(data.reason, "artifact check failed");
      delivery.last_at = event.at;
      metrics.fetches += 1;
      const ref = asString(data.ref);
      const art = task.artifacts.find((a) => a.ref === ref);
      if (art) {
        art.verified = false;
        art.error = delivery.artifact_error;
      }
      break;
    }

    case "artifact_verified": {
      const delivery = upsertDelivery(task, event);
      delivery.events.push("artifact_verified");
      delivery.artifact_error = undefined;
      delivery.last_at = event.at;
      metrics.fetches += 1;
      const ref = asString(data.ref);
      const art = task.artifacts.find((a) => a.ref === ref);
      if (art) {
        art.verified = true;
        art.error = undefined;
      }
      break;
    }

    case "injection_intent": {
      const delivery = upsertDelivery(task, event);
      delivery.events.push("injection_intent");
      delivery.last_at = event.at;
      break;
    }

    case "injected": {
      const delivery = upsertDelivery(task, event);
      delivery.state = "injected";
      delivery.events.push("injected");
      delivery.evidence =
        typeof data.evidence === "string" ? data.evidence : delivery.evidence;
      delivery.last_at = event.at;
      metrics.injections += 1;
      break;
    }

    case "unknown": {
      const delivery = upsertDelivery(task, event);
      delivery.state = "unknown";
      delivery.events.push("unknown");
      delivery.last_at = event.at;
      break;
    }

    case "acked": {
      const delivery = upsertDelivery(task, event);
      delivery.state = "acked";
      delivery.events.push("acked");
      delivery.last_at = event.at;
      break;
    }

    case "retry_scheduled": {
      const delivery = upsertDelivery(task, event);
      delivery.events.push("retry_scheduled");
      delivery.retry_count += 1;
      delivery.last_at = event.at;
      break;
    }

    case "started":
      task.stage = "in_progress";
      break;

    case "submitted":
      task.stage = "in_review";
      task.submission = {
        submitted_by: event.actor_id,
        submitted_at: event.at,
        commit: typeof data.commit === "string" ? data.commit : undefined,
        changes: asDisplayList(data.changes),
        artifacts: asDisplayList(data.artifacts),
        checks: Array.isArray(data.checks)
          ? data.checks.map(formatCheckEntry).filter((s) => s.length > 0)
          : [],
        gaps: asDisplayList(data.gaps),
      };
      break;

    case "task.accepted":
      task.stage = "done";
      task.return_reason = undefined;
      task.verification = {
        verdict: "accept",
        verified_by: event.actor_id,
        verified_at: event.at,
        evidence: asDisplayList(data.evidence),
      };
      break;

    case "task.returned":
      task.stage = "in_progress";
      task.return_reason = asString(data.reason);
      task.verification = {
        verdict: "return",
        verified_by: event.actor_id,
        verified_at: event.at,
        evidence: asDisplayList(data.evidence),
        reason: asString(data.reason),
      };
      break;

    case "decision.opened": {
      const decisionId = asString(data.decision_id);
      const blocks = asStringArray(data.blocks);
      decisions[decisionId] = {
        decision_id: decisionId,
        task_id: event.task_id,
        category: asString(data.category, "prototype") as DecisionCategory,
        subject_ref: asString(data.subject_ref),
        revision: typeof data.revision === "number" ? data.revision : 1,
        background: asString(data.background),
        choices: asChoices(data.choices),
        recommended: asString(data.recommended),
        rationale: asString(data.rationale),
        evidence: asStringArray(data.evidence),
        approvers: asStringArray(data.approvers),
        blocks,
        no_action: asString(data.no_action),
        deadline: typeof data.deadline === "string" ? data.deadline : undefined,
        status: "pending",
        stale_approval_invalidated: false,
        last_at: event.at,
      };
      for (const blockedTaskId of blocks) {
        const target =
          blockedTaskId === task.task_id
            ? task
            : ensureTask(tasks, blockedTaskId, event.at);
        if (!target.blocked_by_decisions.includes(decisionId)) {
          target.blocked_by_decisions.push(decisionId);
        }
        tasks[blockedTaskId] = target;
      }
      break;
    }

    case "decision.revised": {
      const decisionId = asString(data.decision_id);
      const prev = decisions[decisionId];
      if (prev) {
        decisions[decisionId] = {
          ...prev,
          subject_ref: asString(data.subject_ref, prev.subject_ref),
          revision:
            typeof data.revision === "number"
              ? data.revision
              : prev.revision + 1,
          background: asString(data.background, prev.background),
          choices: data.choices ? asChoices(data.choices) : prev.choices,
          recommended: asString(data.recommended, prev.recommended),
          rationale: asString(data.rationale, prev.rationale),
          evidence: data.evidence
            ? asStringArray(data.evidence)
            : prev.evidence,
          approvers: data.approvers
            ? asStringArray(data.approvers)
            : prev.approvers,
          blocks: data.blocks ? asStringArray(data.blocks) : prev.blocks,
          no_action: asString(data.no_action, prev.no_action),
          deadline:
            typeof data.deadline === "string" ? data.deadline : prev.deadline,
          status: "pending",
          resolved_by: undefined,
          resolved_choice: undefined,
          resolved_reason: undefined,
          resolved_at: undefined,
          stale_approval_invalidated: prev.status !== "pending",
          last_at: event.at,
        };
        const blocks = data.blocks ? asStringArray(data.blocks) : prev.blocks;
        for (const blockedTaskId of blocks) {
          const target =
            blockedTaskId === task.task_id
              ? task
              : ensureTask(tasks, blockedTaskId, event.at);
          if (!target.blocked_by_decisions.includes(decisionId)) {
            target.blocked_by_decisions.push(decisionId);
          }
          tasks[blockedTaskId] = target;
        }
      }
      break;
    }

    case "decision.resolved": {
      const decisionId = asString(data.decision_id);
      const prev = decisions[decisionId];
      if (prev) {
        const choiceId = asString(data.choice_id);
        decisions[decisionId] = {
          ...prev,
          status: "resolved",
          resolved_by: event.actor_id,
          resolved_choice: choiceId,
          resolved_reason: asString(data.reason),
          resolved_at: event.at,
          last_at: event.at,
        };
        metrics.decisionsRecorded += 1;
        for (const blockedTaskId of prev.blocks) {
          const target =
            blockedTaskId === task.task_id ? task : tasks[blockedTaskId];
          if (target) {
            target.blocked_by_decisions = target.blocked_by_decisions.filter(
              (id) => id !== decisionId,
            );
            if (choiceId === "reject") {
              target.return_reason = asString(
                data.reason,
                `Rejected by ${decisionId}`,
              );
            }
            tasks[blockedTaskId] = target;
          }
        }
      }
      break;
    }
  }

  tasks[event.task_id] = task;

  return {
    room_id: state.room_id,
    lastSeq: Math.max(state.lastSeq, event.seq),
    seenEventIds: [...state.seenEventIds, event.event_id],
    tasks,
    decisions,
    metrics,
  };
}

export function makeRequestId(prefix = "req"): string {
  const rand = Math.random().toString(36).slice(2, 10);
  return `${prefix}-${Date.now().toString(36)}-${rand}`;
}

export function buildTaskCreateCommand(params: {
  roomId: string;
  taskId: string;
  workspaceId: string;
  goal: string;
  assignee: string;
  verifier?: string;
  scope: string[];
  forbidden?: string[];
  acceptance: string[];
  repo?: string;
  baseline?: string;
  sourceMessage?: SourceMessageRef;
  contextRefs?: ContextRef[];
  collaboration?: CollaborationView;
}): RoomV2Command {
  return {
    v: 2,
    room_id: params.roomId,
    task_id: params.taskId,
    request_id: makeRequestId("task"),
    expected_version: 0,
    kind: "task.create",
    data: {
      workspace_id: params.workspaceId,
      goal: params.goal,
      assignee: params.assignee,
      ...(params.verifier ? { verifier: params.verifier } : {}),
      scope: params.scope,
      forbidden: params.forbidden ?? [],
      depends_on: [],
      acceptance: params.acceptance,
      ...(params.repo ? { repo: params.repo } : {}),
      ...(params.baseline ? { baseline: params.baseline } : {}),
      ...(params.sourceMessage ? { source_message: params.sourceMessage } : {}),
      ...(params.contextRefs?.length
        ? { context_refs: params.contextRefs }
        : {}),
      ...(params.collaboration ? { collaboration: params.collaboration } : {}),
      artifacts: [],
    },
  };
}

export function buildTaskReassignCommand(params: {
  roomId: string;
  taskId: string;
  expectedVersion: number;
  assignee: string;
  reason: string;
}): RoomV2Command {
  return {
    v: 2,
    room_id: params.roomId,
    task_id: params.taskId,
    request_id: makeRequestId("reassign"),
    expected_version: params.expectedVersion,
    kind: "task.reassign",
    data: {
      assignee: params.assignee,
      reason: params.reason,
    },
  };
}

export function buildContextChangedCommand(params: {
  roomId: string;
  reason: string;
  changes: ContextDiff[];
  invalidateDecisions?: boolean;
}): RoomV2Command {
  return {
    v: 2,
    room_id: params.roomId,
    task_id: "_context",
    request_id: makeRequestId("ctx"),
    kind: "context.changed",
    data: {
      reason: params.reason,
      changes: params.changes,
      invalidate_decisions: params.invalidateDecisions ?? true,
    },
  };
}

export function buildTaskResumeCommand(params: {
  roomId: string;
  taskId: string;
  expectedVersion: number;
  reason: string;
  contextRefs?: ContextRef[];
}): RoomV2Command {
  return {
    v: 2,
    room_id: params.roomId,
    task_id: params.taskId,
    request_id: makeRequestId("resume"),
    expected_version: params.expectedVersion,
    kind: "task.resume",
    data: {
      reason: params.reason,
      ...(params.contextRefs?.length
        ? { context_refs: params.contextRefs }
        : {}),
    },
  };
}

export function buildCollaborationRevealCommand(params: {
  roomId: string;
  taskId: string;
  expectedVersion: number;
  reason: string;
}): RoomV2Command {
  return {
    v: 2,
    room_id: params.roomId,
    task_id: params.taskId,
    request_id: makeRequestId("reveal"),
    expected_version: params.expectedVersion,
    kind: "collaboration.reveal",
    data: { reason: params.reason },
  };
}

export function buildCollaborationArbitrateCommand(params: {
  roomId: string;
  taskId: string;
  expectedVersion: number;
  selectedCandidate: string;
  citedCandidates: string[];
  missingEvidence: string[];
  rationale: string;
}): RoomV2Command {
  return {
    v: 2,
    room_id: params.roomId,
    task_id: params.taskId,
    request_id: makeRequestId("arbitrate"),
    expected_version: params.expectedVersion,
    kind: "collaboration.arbitrate",
    data: {
      selected_candidate: params.selectedCandidate,
      cited_candidates: params.citedCandidates,
      missing_evidence: params.missingEvidence,
      rationale: params.rationale,
    },
  };
}

export function buildTaskLinkMessageCommand(params: {
  roomId: string;
  taskId: string;
  expectedVersion: number;
  sourceMessage: SourceMessageRef;
}): RoomV2Command {
  return {
    v: 2,
    room_id: params.roomId,
    task_id: params.taskId,
    request_id: makeRequestId("link"),
    expected_version: params.expectedVersion,
    kind: "task.link_message",
    data: { source_message: params.sourceMessage },
  };
}

export function buildDeliveryReconcileCommand(params: {
  roomId: string;
  taskId: string;
  expectedVersion: number;
  deliveryId: string;
}): RoomV2Command {
  return {
    v: 2,
    room_id: params.roomId,
    task_id: params.taskId,
    request_id: makeRequestId("reconcile"),
    expected_version: params.expectedVersion,
    kind: "delivery.reconcile",
    data: { delivery_id: params.deliveryId },
  };
}

export function buildTaskSetVerifierCommand(params: {
  roomId: string;
  taskId: string;
  expectedVersion: number;
  verifier: string;
}): RoomV2Command {
  return {
    v: 2,
    room_id: params.roomId,
    task_id: params.taskId,
    request_id: makeRequestId("verifier"),
    expected_version: params.expectedVersion,
    kind: "task.set_verifier",
    data: { verifier: params.verifier },
  };
}

export function buildTaskVerifyCommand(params: {
  roomId: string;
  taskId: string;
  expectedVersion: number;
  verdict: "accept" | "return";
  evidence: string[];
  reason?: string;
}): RoomV2Command {
  return {
    v: 2,
    room_id: params.roomId,
    task_id: params.taskId,
    request_id: makeRequestId("verify"),
    expected_version: params.expectedVersion,
    kind: "task.verify",
    data: {
      verdict: params.verdict,
      evidence: params.evidence,
      ...(params.verdict === "return" ? { reason: params.reason ?? "" } : {}),
    },
  };
}

export function buildDecisionOpenCommand(params: {
  roomId: string;
  taskId: string;
  expectedVersion: number;
  decisionId: string;
  category: DecisionCategory;
  subjectRef: string;
  background: string;
  choices: DecisionChoice[];
  recommended: string;
  rationale: string;
  evidence: string[];
  approvers: string[];
  noAction: string;
  deadline?: string;
}): RoomV2Command {
  return {
    v: 2,
    room_id: params.roomId,
    task_id: params.taskId,
    request_id: makeRequestId("decision"),
    expected_version: params.expectedVersion,
    kind: "decision.open",
    data: {
      decision_id: params.decisionId,
      category: params.category,
      subject_ref: params.subjectRef,
      revision: 1,
      background: params.background,
      choices: params.choices,
      recommended: params.recommended,
      rationale: params.rationale,
      evidence: params.evidence,
      approvers: params.approvers,
      blocks: [params.taskId],
      no_action: params.noAction,
      ...(params.deadline ? { deadline: params.deadline } : {}),
    },
  };
}

export function buildDecisionResolveCommand(params: {
  roomId: string;
  taskId: string;
  decisionId: string;
  choiceId: string;
  expectedRevision: number;
  reason: string;
}): RoomV2Command {
  return {
    v: 2,
    room_id: params.roomId,
    task_id: params.taskId,
    request_id: makeRequestId("resolve"),
    kind: "decision.resolve",
    data: {
      decision_id: params.decisionId,
      choice_id: params.choiceId,
      expected_revision: params.expectedRevision,
      reason: params.reason,
    },
  };
}
