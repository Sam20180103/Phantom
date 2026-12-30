import type { TaskView } from "@/features/room/lib/roomV2";

export const DISPATCH_POLICY_ENDPOINT = "/api/room/dispatch-policy";
export const MAX_TEMPORARY_GRANT_TASKS = 5;

export type DispatchPolicyMode = "manual" | "batch" | "automatic";

export type DispatchPolicyGrantType = "project" | "bootstrap";

export type DispatchPolicyTaskStatus = "pending" | "dispatched";

export type DispatchAuditEntry = {
  id: number;
  actor: string;
  action: string;
  task_id: string | null;
  detail: Record<string, unknown>;
  created_at: number;
};

export type DispatchPolicyTask = {
  task_id: string;
  goal: string;
  assignee: string;
  scope: string[];
  acceptance: string[];
  reason: string;
  proposer?: string;
  status: DispatchPolicyTaskStatus;
  stage?: string | null;
  delivery?: string | null;
};

export type DispatchPolicyState = {
  configured?: boolean;
  grant_type?: DispatchPolicyGrantType;
  project_id: string;
  grant_revision: string;
  mode: DispatchPolicyMode;
  stored_mode?: DispatchPolicyMode;
  effective_mode?: DispatchPolicyMode;
  restricted_by_repo?: boolean;
  expires_at_ms: number | null;
  revoked: boolean;
  coordinator: string;
  coordinators?: string[];
  tasks: DispatchPolicyTask[];
  recent_audit?: DispatchAuditEntry[];
};

export type DispatchPolicyPostPayload =
  | { action: "revoke"; project_id: string; grant_revision: string }
  | {
      action: "confirm";
      project_id: string;
      grant_revision: string;
      task_ids: string[];
    }
  | {
      action: "discard";
      project_id: string;
      grant_revision: string;
      task_ids: string[];
    }
  | {
      action: "mode";
      project_id: string;
      grant_revision: string;
      mode: DispatchPolicyMode;
    }
  | {
      action: "coordinator";
      project_id: string;
      grant_revision: string;
      coordinator: string;
    };

export type DispatchPolicyErrorKind =
  | "unauthorized"
  | "forbidden"
  | "conflict"
  | "unavailable"
  | "http"
  | "network"
  | "invalid_response"
  | "invalid_request";

export class DispatchPolicyApiError extends Error {
  readonly kind: DispatchPolicyErrorKind;
  readonly status?: number;

  constructor(kind: DispatchPolicyErrorKind, message: string, status?: number) {
    super(message);
    this.name = "DispatchPolicyApiError";
    this.kind = kind;
    this.status = status;
  }
}

export function isUnauthorizedPolicyError(error: unknown): boolean {
  return (
    error instanceof DispatchPolicyApiError &&
    (error.kind === "unauthorized" || error.kind === "forbidden")
  );
}

export function isReloadablePolicyError(error: unknown): boolean {
  return (
    error instanceof DispatchPolicyApiError &&
    (error.status === 403 || error.status === 409)
  );
}

export type DispatchPolicyFetch = (
  input: RequestInfo | URL,
  init?: RequestInit,
) => Promise<Response>;

export type DispatchPolicyClientOptions = {
  fetchImpl?: DispatchPolicyFetch;
  endpoint?: string;
};

export type DispatchPolicyClient = {
  getPolicy: () => Promise<DispatchPolicyState>;
  postAction: (payload: DispatchPolicyPostPayload) => Promise<void>;
  mutateAndReload: (
    payload: DispatchPolicyPostPayload,
  ) => Promise<DispatchPolicyState>;
};

export type DispatchPolicyMutationResult =
  | { ok: true; policy: DispatchPolicyState }
  | {
      ok: false;
      unauthorized: boolean;
      reloadedPolicy?: DispatchPolicyState;
      error: string;
      status?: number;
    };

export type DispatchGrantStatus =
  | "unconfigured"
  | "manual"
  | "unauthorized"
  | "unavailable"
  | "revoked"
  | "expired"
  | "active";

export type DispatchGrantEvaluation = {
  status: DispatchGrantStatus;
  label: string;
  detail: string;
  hasActiveGrant: boolean;
  canChangeMode: boolean;
  canConfirm: boolean;
  canRevoke: boolean;
  isExpired: boolean;
  remainingMs: number | null;
};

export type LifecycleTone = "neutral" | "info" | "success" | "warn" | "danger";

export type LifecycleBadge = {
  label: string;
  detail?: string;
  tone: LifecycleTone;
};

export type TaskLifecycleStatus = {
  created: LifecycleBadge;
  delivery: LifecycleBadge;
  claimed: LifecycleBadge;
  verified: LifecycleBadge;
};

const VALID_MODES: ReadonlySet<string> = new Set<DispatchPolicyMode>([
  "manual",
  "batch",
  "automatic",
]);

const VALID_TASK_STATUSES: ReadonlySet<string> =
  new Set<DispatchPolicyTaskStatus>(["pending", "dispatched"]);

function isRecord(value: unknown): value is Record<string, unknown> {
  return Boolean(value && typeof value === "object" && !Array.isArray(value));
}

function isNonEmptyString(value: unknown): value is string {
  return typeof value === "string" && value.trim().length > 0;
}

function isStringArray(value: unknown): value is string[] {
  return (
    Array.isArray(value) && value.every((item) => typeof item === "string")
  );
}

export function isDispatchPolicyMode(
  value: unknown,
): value is DispatchPolicyMode {
  return typeof value === "string" && VALID_MODES.has(value);
}

export function parseDispatchPolicyState(raw: unknown): DispatchPolicyState {
  if (!isRecord(raw)) {
    throw new DispatchPolicyApiError(
      "invalid_response",
      "Dispatch policy response must be a JSON object.",
    );
  }
  if (!isNonEmptyString(raw.project_id)) {
    throw new DispatchPolicyApiError(
      "invalid_response",
      "Dispatch policy is missing a valid project_id.",
    );
  }
  if (!isNonEmptyString(raw.grant_revision)) {
    throw new DispatchPolicyApiError(
      "invalid_response",
      "Dispatch policy is missing a valid grant_revision.",
    );
  }
  if (!isDispatchPolicyMode(raw.mode)) {
    throw new DispatchPolicyApiError(
      "invalid_response",
      `Unsupported dispatch policy mode: ${String(raw.mode)}.`,
    );
  }
  if (
    raw.expires_at_ms !== null &&
    (typeof raw.expires_at_ms !== "number" ||
      !Number.isFinite(raw.expires_at_ms))
  ) {
    throw new DispatchPolicyApiError(
      "invalid_response",
      "Dispatch policy expires_at_ms must be a finite number or null.",
    );
  }
  if (typeof raw.revoked !== "boolean") {
    throw new DispatchPolicyApiError(
      "invalid_response",
      "Dispatch policy revoked flag must be a boolean.",
    );
  }
  if (typeof raw.coordinator !== "string") {
    throw new DispatchPolicyApiError(
      "invalid_response",
      "Dispatch policy coordinator must be a string.",
    );
  }
  if (!Array.isArray(raw.tasks)) {
    throw new DispatchPolicyApiError(
      "invalid_response",
      "Dispatch policy tasks must be an array.",
    );
  }

  const seenIds = new Set<string>();
  const tasks: DispatchPolicyTask[] = raw.tasks.map((item, idx) => {
    if (!isRecord(item)) {
      throw new DispatchPolicyApiError(
        "invalid_response",
        `Dispatch policy task[${idx}] must be an object.`,
      );
    }
    if (!isNonEmptyString(item.task_id)) {
      throw new DispatchPolicyApiError(
        "invalid_response",
        `Dispatch policy task[${idx}] is missing task_id.`,
      );
    }
    const taskId = item.task_id.trim();
    if (seenIds.has(taskId)) {
      throw new DispatchPolicyApiError(
        "invalid_response",
        `Duplicate task_id in dispatch policy: ${taskId}.`,
      );
    }
    seenIds.add(taskId);
    if (typeof item.goal !== "string") {
      throw new DispatchPolicyApiError(
        "invalid_response",
        `Task ${taskId} is missing goal.`,
      );
    }
    if (!isNonEmptyString(item.assignee)) {
      throw new DispatchPolicyApiError(
        "invalid_response",
        `Task ${taskId} is missing assignee.`,
      );
    }
    if (!isStringArray(item.scope)) {
      throw new DispatchPolicyApiError(
        "invalid_response",
        `Task ${taskId} scope must be a string array.`,
      );
    }
    if (!isStringArray(item.acceptance)) {
      throw new DispatchPolicyApiError(
        "invalid_response",
        `Task ${taskId} acceptance must be a string array.`,
      );
    }
    if (typeof item.reason !== "string") {
      throw new DispatchPolicyApiError(
        "invalid_response",
        `Task ${taskId} is missing assignment reason.`,
      );
    }
    if (
      typeof item.status !== "string" ||
      !VALID_TASK_STATUSES.has(item.status)
    ) {
      throw new DispatchPolicyApiError(
        "invalid_response",
        `Task ${taskId} has unsupported status: ${String(item.status)}.`,
      );
    }
    if (
      item.stage !== undefined &&
      item.stage !== null &&
      typeof item.stage !== "string"
    ) {
      throw new DispatchPolicyApiError(
        "invalid_response",
        `Task ${taskId} stage must be a string or null.`,
      );
    }
    if (
      item.delivery !== undefined &&
      item.delivery !== null &&
      typeof item.delivery !== "string"
    ) {
      throw new DispatchPolicyApiError(
        "invalid_response",
        `Task ${taskId} delivery must be a string or null.`,
      );
    }
    const stage =
      typeof item.stage === "string" && item.stage.trim().length > 0
        ? item.stage.trim()
        : null;
    const delivery =
      typeof item.delivery === "string" && item.delivery.trim().length > 0
        ? item.delivery.trim()
        : null;
    const proposer =
      typeof item.proposer === "string" && item.proposer.trim().length > 0
        ? item.proposer.trim()
        : undefined;
    return {
      task_id: taskId,
      goal: item.goal,
      assignee: item.assignee.trim(),
      scope: [...item.scope],
      acceptance: [...item.acceptance],
      reason: item.reason,
      ...(proposer ? { proposer } : {}),
      status: item.status as DispatchPolicyTaskStatus,
      stage,
      delivery,
    };
  });

  const grantType: DispatchPolicyGrantType | undefined =
    raw.grant_type === "project" || raw.grant_type === "bootstrap"
      ? raw.grant_type
      : undefined;
  const storedMode = isDispatchPolicyMode(raw.stored_mode)
    ? raw.stored_mode
    : undefined;
  const effectiveMode = isDispatchPolicyMode(raw.effective_mode)
    ? raw.effective_mode
    : undefined;
  const restrictedByRepo =
    typeof raw.restricted_by_repo === "boolean"
      ? raw.restricted_by_repo
      : undefined;
  const coordinators = isStringArray(raw.coordinators)
    ? raw.coordinators.map((c) => c.trim()).filter(Boolean)
    : undefined;
  const recentAudit: DispatchAuditEntry[] | undefined = Array.isArray(
    raw.recent_audit,
  )
    ? raw.recent_audit
        .filter((entry): entry is Record<string, unknown> => isRecord(entry))
        .map((entry) => ({
          id: typeof entry.id === "number" ? entry.id : 0,
          actor: typeof entry.actor === "string" ? entry.actor : "",
          action: typeof entry.action === "string" ? entry.action : "",
          task_id: typeof entry.task_id === "string" ? entry.task_id : null,
          detail: isRecord(entry.detail) ? entry.detail : {},
          created_at:
            typeof entry.created_at === "number" ? entry.created_at : 0,
        }))
    : undefined;

  return {
    ...(raw.configured === false ? { configured: false } : {}),
    ...(grantType ? { grant_type: grantType } : {}),
    project_id: raw.project_id.trim(),
    grant_revision: raw.grant_revision,
    mode: raw.mode,
    ...(storedMode ? { stored_mode: storedMode } : {}),
    ...(effectiveMode ? { effective_mode: effectiveMode } : {}),
    ...(restrictedByRepo !== undefined
      ? { restricted_by_repo: restrictedByRepo }
      : {}),
    expires_at_ms: raw.expires_at_ms,
    revoked: raw.revoked,
    coordinator: raw.coordinator.trim(),
    ...(coordinators ? { coordinators } : {}),
    tasks,
    ...(recentAudit ? { recent_audit: recentAudit } : {}),
  };
}

export function serializeDispatchPolicyPayload(
  payload: DispatchPolicyPostPayload,
): string {
  if (!isNonEmptyString(payload.project_id)) {
    throw new DispatchPolicyApiError(
      "invalid_request",
      "project_id is required.",
    );
  }
  if (!isNonEmptyString(payload.grant_revision)) {
    throw new DispatchPolicyApiError(
      "invalid_request",
      "grant_revision is required.",
    );
  }
  const projectId = payload.project_id.trim();
  const grantRevision = payload.grant_revision;

  if (payload.action === "revoke") {
    return JSON.stringify({
      action: "revoke",
      project_id: projectId,
      grant_revision: grantRevision,
    });
  }

  if (payload.action === "mode") {
    if (!isDispatchPolicyMode(payload.mode)) {
      throw new DispatchPolicyApiError(
        "invalid_request",
        `Unsupported dispatch mode: ${String(payload.mode)}.`,
      );
    }
    return JSON.stringify({
      action: "mode",
      project_id: projectId,
      grant_revision: grantRevision,
      mode: payload.mode,
    });
  }

  if (payload.action === "coordinator") {
    return JSON.stringify({
      action: "coordinator",
      project_id: projectId,
      grant_revision: grantRevision,
      coordinator: payload.coordinator.trim(),
    });
  }

  if (payload.action === "confirm" || payload.action === "discard") {
    const uniqueIds: string[] = [];
    const seen = new Set<string>();
    for (const rawId of payload.task_ids) {
      if (!isNonEmptyString(rawId)) {
        throw new DispatchPolicyApiError(
          "invalid_request",
          "task_ids must contain non-empty task IDs.",
        );
      }
      const trimmed = rawId.trim();
      if (!seen.has(trimmed)) {
        seen.add(trimmed);
        uniqueIds.push(trimmed);
      }
    }
    if (uniqueIds.length === 0) {
      throw new DispatchPolicyApiError(
        "invalid_request",
        payload.action === "discard"
          ? "Select at least one pending task to discard."
          : "Select at least one pending task to confirm.",
      );
    }
    return JSON.stringify({
      action: payload.action,
      project_id: projectId,
      grant_revision: grantRevision,
      task_ids: uniqueIds,
    });
  }

  throw new DispatchPolicyApiError(
    "invalid_request",
    "Unsupported dispatch policy action.",
  );
}

function sanitizeHttpErrorBody(status: number, bodyText: string): string {
  const trimmed = bodyText.trim();
  if (!trimmed) return `HTTP ${status}`;
  try {
    const parsed = JSON.parse(trimmed) as {
      error?: unknown;
      message?: unknown;
    };
    const detail =
      typeof parsed.error === "string" && parsed.error.trim()
        ? parsed.error.trim()
        : typeof parsed.message === "string" && parsed.message.trim()
          ? parsed.message.trim()
          : "";
    if (detail) return `${detail} (HTTP ${status})`;
  } catch {
    // Fall through to plain-text / HTML sanitization.
  }
  if (/^(?:<!doctype\s+html\b|<html\b|<head\b|<body\b)/i.test(trimmed)) {
    if (status === 404) {
      return "Dispatch policy endpoint is not enabled on this Hub. (HTTP 404)";
    }
    return `Hub returned an HTML error page instead of JSON. (HTTP ${status})`;
  }
  const singleLine = trimmed.replace(/\s+/g, " ");
  const clipped =
    singleLine.length > 220 ? `${singleLine.slice(0, 217)}...` : singleLine;
  return `${clipped} (HTTP ${status})`;
}

async function toHttpError(res: Response): Promise<DispatchPolicyApiError> {
  let body = "";
  try {
    body = await res.text();
  } catch {
    body = "";
  }
  const detail = sanitizeHttpErrorBody(res.status, body);
  if (res.status === 401) {
    return new DispatchPolicyApiError("unauthorized", detail, res.status);
  }
  if (res.status === 403) {
    return new DispatchPolicyApiError("forbidden", detail, res.status);
  }
  if (res.status === 409) {
    return new DispatchPolicyApiError("conflict", detail, res.status);
  }
  if (res.status === 404 || res.status === 501) {
    return new DispatchPolicyApiError("unavailable", detail, res.status);
  }
  return new DispatchPolicyApiError("http", detail, res.status);
}

function resolveFetch(fetchImpl?: DispatchPolicyFetch): DispatchPolicyFetch {
  if (fetchImpl) return fetchImpl;
  if (typeof globalThis.fetch === "function") {
    return globalThis.fetch.bind(globalThis);
  }
  throw new DispatchPolicyApiError(
    "network",
    "Fetch API is unavailable in this environment.",
  );
}

export function createDispatchPolicyClient(
  options: DispatchPolicyClientOptions = {},
): DispatchPolicyClient {
  const endpoint = options.endpoint ?? DISPATCH_POLICY_ENDPOINT;

  const getPolicy = async (): Promise<DispatchPolicyState> => {
    const fetchFn = resolveFetch(options.fetchImpl);
    let res: Response;
    try {
      res = await fetchFn(endpoint, {
        method: "GET",
        credentials: "same-origin",
        headers: {
          Accept: "application/json",
        },
      });
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      throw new DispatchPolicyApiError(
        "network",
        `Failed to load dispatch policy: ${msg}`,
      );
    }

    if (!res.ok) {
      throw await toHttpError(res);
    }

    let raw: unknown;
    try {
      raw = await res.json();
    } catch {
      throw new DispatchPolicyApiError(
        "invalid_response",
        "Hub returned invalid JSON for dispatch policy.",
        res.status,
      );
    }
    return parseDispatchPolicyState(raw);
  };

  const postAction = async (
    payload: DispatchPolicyPostPayload,
  ): Promise<void> => {
    const body = serializeDispatchPolicyPayload(payload);
    const fetchFn = resolveFetch(options.fetchImpl);
    let res: Response;
    try {
      res = await fetchFn(endpoint, {
        method: "POST",
        credentials: "same-origin",
        headers: {
          Accept: "application/json",
          "Content-Type": "application/json",
        },
        body,
      });
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      throw new DispatchPolicyApiError(
        "network",
        `Failed to submit dispatch policy action: ${msg}`,
      );
    }

    if (!res.ok) {
      throw await toHttpError(res);
    }
  };

  const mutateAndReload = async (
    payload: DispatchPolicyPostPayload,
  ): Promise<DispatchPolicyState> => {
    await postAction(payload);
    return getPolicy();
  };

  return {
    getPolicy,
    postAction,
    mutateAndReload,
  };
}

export function fetchDispatchPolicy(
  options?: DispatchPolicyClientOptions,
): Promise<DispatchPolicyState> {
  return createDispatchPolicyClient(options).getPolicy();
}

export function postDispatchPolicyAction(
  payload: DispatchPolicyPostPayload,
  options?: DispatchPolicyClientOptions,
): Promise<void> {
  return createDispatchPolicyClient(options).postAction(payload);
}

export function mutateDispatchPolicyAndReload(
  payload: DispatchPolicyPostPayload,
  options?: DispatchPolicyClientOptions,
): Promise<DispatchPolicyState> {
  return createDispatchPolicyClient(options).mutateAndReload(payload);
}

export async function runDispatchPolicyMutation(
  client: DispatchPolicyClient,
  payload: DispatchPolicyPostPayload,
): Promise<DispatchPolicyMutationResult> {
  try {
    await client.postAction(payload);
  } catch (err) {
    const baseMsg = err instanceof Error ? err.message : String(err);
    const status =
      err instanceof DispatchPolicyApiError ? err.status : undefined;

    if (isReloadablePolicyError(err)) {
      const prefix =
        status === 409
          ? `Policy revision conflict (${baseMsg})`
          : `Policy action forbidden (${baseMsg})`;
      try {
        const reloadedPolicy = await client.getPolicy();
        return {
          ok: false,
          unauthorized: false,
          reloadedPolicy,
          error: `${prefix}. Reloaded latest policy from Hub.`,
          status,
        };
      } catch (reloadErr) {
        const reloadMsg =
          reloadErr instanceof Error ? reloadErr.message : String(reloadErr);
        const reloadStatus =
          reloadErr instanceof DispatchPolicyApiError
            ? reloadErr.status
            : status;
        return {
          ok: false,
          unauthorized: isUnauthorizedPolicyError(reloadErr),
          error: `${prefix}. Reload failed: ${reloadMsg}`,
          status: reloadStatus,
        };
      }
    }

    return {
      ok: false,
      unauthorized: isUnauthorizedPolicyError(err),
      error: baseMsg,
      status,
    };
  }

  try {
    const policy = await client.getPolicy();
    return { ok: true, policy };
  } catch (reloadErr) {
    return {
      ok: false,
      unauthorized: isUnauthorizedPolicyError(reloadErr),
      error: reloadErr instanceof Error ? reloadErr.message : String(reloadErr),
      status:
        reloadErr instanceof DispatchPolicyApiError
          ? reloadErr.status
          : undefined,
    };
  }
}

export function filterSelectableTaskIds(
  policy: DispatchPolicyState,
  selectedIds: readonly string[],
): string[] {
  const pendingIds = new Set(
    policy.tasks
      .filter((task) => task.status === "pending")
      .map((task) => task.task_id),
  );
  const out: string[] = [];
  const seen = new Set<string>();
  for (const id of selectedIds) {
    if (pendingIds.has(id) && !seen.has(id)) {
      seen.add(id);
      out.push(id);
    }
  }
  return out;
}

export function buildConfirmPayload(
  policy: DispatchPolicyState,
  selectedIds: readonly string[],
): Extract<DispatchPolicyPostPayload, { action: "confirm" }> | null {
  const taskIds = filterSelectableTaskIds(policy, selectedIds);
  if (taskIds.length === 0) return null;
  return {
    action: "confirm",
    project_id: policy.project_id,
    grant_revision: policy.grant_revision,
    task_ids: taskIds,
  };
}

export function buildDiscardPayload(
  policy: DispatchPolicyState,
  selectedIds: readonly string[],
): Extract<DispatchPolicyPostPayload, { action: "discard" }> | null {
  const taskIds = filterSelectableTaskIds(policy, selectedIds);
  if (taskIds.length === 0) return null;
  return {
    action: "discard",
    project_id: policy.project_id,
    grant_revision: policy.grant_revision,
    task_ids: taskIds,
  };
}

export function evaluateDispatchGrant(
  policy: DispatchPolicyState | null,
  options: {
    authorized: boolean;
    nowMs?: number;
    unauthorizedReason?: string;
  },
): DispatchGrantEvaluation {
  if (!options.authorized) {
    return {
      status: "unauthorized",
      label: "Unauthorized",
      detail:
        options.unauthorizedReason ??
        "Same-origin Hub admin authorization is required. Controls are disabled.",
      hasActiveGrant: false,
      canChangeMode: false,
      canConfirm: false,
      canRevoke: false,
      isExpired: true,
      remainingMs: null,
    };
  }

  if (!policy) {
    return {
      status: "unavailable",
      label: "Unavailable",
      detail: "No dispatch policy loaded from Hub.",
      hasActiveGrant: false,
      canChangeMode: false,
      canConfirm: false,
      canRevoke: false,
      isExpired: true,
      remainingMs: null,
    };
  }

  if (policy.grant_type === "project") {
    const pendingCount = policy.tasks.filter(
      (task) => task.status === "pending",
    ).length;
    if (policy.mode === "automatic") {
      return {
        status: "active",
        label: "Automatic Active",
        detail:
          "Project policy active. Authorized coordinator agents can decompose goals, dispatch, track, recover, and verify routine tasks. High-risk decisions still require human approval.",
        hasActiveGrant: true,
        canChangeMode: true,
        canConfirm: false,
        canRevoke: true,
        isExpired: false,
        remainingMs: null,
      };
    }
    if (policy.mode === "batch") {
      return {
        status: "active",
        label: "Batch Confirm",
        detail:
          "Project policy active. Agents stage proposed tasks below; review and batch-confirm selected tasks before execution.",
        hasActiveGrant: true,
        canChangeMode: true,
        canConfirm: pendingCount > 0,
        canRevoke: true,
        isExpired: false,
        remainingMs: null,
      };
    }
    return {
      status: "manual",
      label: "Manual",
      detail: policy.restricted_by_repo
        ? `Restricted to Manual by repository .phantom/agents.yaml policy preference (Hub mode: ${policy.stored_mode ?? "manual"}).`
        : "Manual mode. Create and dispatch tasks manually in Room v2 Tasks. Agent auto-dispatch is stopped.",
      hasActiveGrant: false,
      canChangeMode: true,
      canConfirm: false,
      canRevoke: false,
      isExpired: false,
      remainingMs: null,
    };
  }

  if (policy.configured === false && !policy.revoked) {
    return {
      status: "unconfigured",
      label: "No grant",
      detail:
        "Workspace default only. Batch and automatic dispatch require a separate Hub grant for approved tasks. Manual tasks remain available in Room.",
      hasActiveGrant: false,
      canChangeMode: true,
      canConfirm: false,
      canRevoke: false,
      isExpired: false,
      remainingMs: null,
    };
  }

  const nowMs = options.nowMs ?? Date.now();
  const isExpired =
    policy.expires_at_ms === null ||
    policy.expires_at_ms <= 0 ||
    policy.expires_at_ms <= nowMs;
  const remainingMs =
    policy.expires_at_ms !== null && policy.expires_at_ms > 0
      ? Math.max(0, policy.expires_at_ms - nowMs)
      : null;

  if (policy.revoked) {
    return {
      status: "revoked",
      label: "Revoked",
      detail:
        "Temporary grant has been revoked. Switching mode does not restore authorization.",
      hasActiveGrant: false,
      canChangeMode: false,
      canConfirm: false,
      canRevoke: false,
      isExpired,
      remainingMs,
    };
  }

  if (isExpired) {
    return {
      status: "expired",
      label: "Expired",
      detail:
        "Temporary grant has expired. No auto-renewal; Hub admin must issue a new grant.",
      hasActiveGrant: false,
      canChangeMode: false,
      canConfirm: false,
      canRevoke: false,
      isExpired: true,
      remainingMs: 0,
    };
  }

  const pendingCount = policy.tasks.filter(
    (task) => task.status === "pending",
  ).length;

  return {
    status: "active",
    label: "Active Grant",
    detail:
      policy.mode === "automatic"
        ? "Bounded temporary grant active. Approved cards dispatch automatically without checking chat."
        : policy.mode === "batch"
          ? "Bounded temporary grant active. Review cards and confirm selected pending tasks."
          : "Bounded temporary grant exists, paused in Manual mode.",
    hasActiveGrant: true,
    canChangeMode: true,
    canConfirm: policy.mode === "batch" && pendingCount > 0,
    canRevoke: true,
    isExpired: false,
    remainingMs,
  };
}

export function formatExpiryTimestamp(
  expiresAtMs: number | null,
  nowMs = Date.now(),
): { absolute: string; relative: string } {
  if (
    expiresAtMs === null ||
    !Number.isFinite(expiresAtMs) ||
    expiresAtMs <= 0
  ) {
    return { absolute: "Not set", relative: "No active window" };
  }
  const iso = new Date(expiresAtMs).toISOString().replace(".000Z", "Z");
  const diffMs = expiresAtMs - nowMs;
  const absMins = Math.floor(Math.abs(diffMs) / 60_000);
  const hours = Math.floor(absMins / 60);
  const mins = absMins % 60;
  const span =
    absMins < 1
      ? "<1m"
      : hours > 0
        ? mins > 0
          ? `${hours}h ${mins}m`
          : `${hours}h`
        : `${mins}m`;
  if (diffMs <= 0) {
    return { absolute: iso, relative: `Expired ${span} ago` };
  }
  return { absolute: iso, relative: `${span} left` };
}

function deliveryBadgeFromState(
  state: string,
  attempt?: number,
): LifecycleBadge {
  const detail = attempt !== undefined ? `attempt #${attempt}` : undefined;
  switch (state) {
    case "registered":
      return { label: "Registered", detail, tone: "neutral" };
    case "peer_stored":
      return { label: "Peer stored", detail, tone: "warn" };
    case "injected":
      return { label: "Injected", detail, tone: "info" };
    case "acked":
      return { label: "Acked", detail, tone: "success" };
    case "unknown":
      return {
        label: "Unknown",
        detail: "Reconcile required before resend",
        tone: "danger",
      };
    default:
      return { label: state, detail, tone: "neutral" };
  }
}

export function deriveTaskLifecycleStatus(
  roomTask: TaskView | null | undefined,
  policyTask?: Pick<DispatchPolicyTask, "status" | "stage" | "delivery"> | null,
): TaskLifecycleStatus {
  if (!roomTask) {
    const policyStage = policyTask?.stage?.trim() || null;
    const policyDelivery = policyTask?.delivery?.trim() || null;

    if (policyTask?.status === "dispatched" || policyStage || policyDelivery) {
      const created: LifecycleBadge =
        policyStage === "cancelled"
          ? {
              label: "Cancelled",
              detail: "Reported by Hub policy",
              tone: "danger",
            }
          : {
              label: policyStage ? "Created" : "Dispatched",
              detail: "Reported by Hub policy",
              tone: policyStage ? "success" : "info",
            };

      const delivery: LifecycleBadge = policyDelivery
        ? deliveryBadgeFromState(policyDelivery)
        : {
            label: "Awaiting sync",
            detail: "Waiting for Room v2 delivery event",
            tone: "neutral",
          };

      let claimed: LifecycleBadge;
      if (policyStage === "cancelled") {
        claimed = { label: "Cancelled", tone: "danger" };
      } else if (policyStage === "done" || policyStage === "in_review") {
        claimed = { label: "Submitted", tone: "success" };
      } else if (policyStage === "in_progress") {
        claimed = { label: "In progress", tone: "info" };
      } else if (policyDelivery === "acked") {
        claimed = { label: "Claimed", tone: "info" };
      } else if (policyStage === "open") {
        claimed = { label: "Unclaimed", tone: "neutral" };
      } else {
        claimed = {
          label: "Awaiting sync",
          detail: "Waiting for agent claim or start",
          tone: "neutral",
        };
      }

      let verified: LifecycleBadge;
      if (policyStage === "done") {
        verified = { label: "Accepted", tone: "success" };
      } else if (policyStage === "in_review") {
        verified = { label: "In review", tone: "warn" };
      } else if (policyStage === "cancelled") {
        verified = { label: "Skipped", tone: "neutral" };
      } else {
        verified = {
          label: "Pending",
          detail: "No verification verdict yet",
          tone: "neutral",
        };
      }

      return { created, delivery, claimed, verified };
    }

    return {
      created: {
        label: "Pending",
        detail: "Not created in Room v2 yet",
        tone: "warn",
      },
      delivery: {
        label: "Not sent",
        detail: "Awaiting dispatch",
        tone: "neutral",
      },
      claimed: {
        label: "Unclaimed",
        detail: "Not claimed by assignee",
        tone: "neutral",
      },
      verified: {
        label: "Pending",
        detail: "Not submitted for verification",
        tone: "neutral",
      },
    };
  }

  const created: LifecycleBadge =
    roomTask.stage === "cancelled"
      ? {
          label: "Cancelled",
          detail: roomTask.cancel_reason || "Task cancelled",
          tone: "danger",
        }
      : {
          label: "Created",
          detail: `v${roomTask.version}${roomTask.creator ? ` by ${roomTask.creator}` : ""}`,
          tone: "success",
        };

  const latestDelivery = roomTask.deliveries[roomTask.deliveries.length - 1];
  const delivery: LifecycleBadge = latestDelivery
    ? deliveryBadgeFromState(latestDelivery.state, latestDelivery.attempt)
    : policyTask?.delivery?.trim()
      ? deliveryBadgeFromState(policyTask.delivery.trim())
      : {
          label: "Pending",
          detail: "No delivery attempt recorded",
          tone: "neutral",
        };

  const hasAckedDelivery = roomTask.deliveries.some(
    (d) => d.state === "acked" || d.events.includes("acked"),
  );
  let claimed: LifecycleBadge;
  if (roomTask.stage === "cancelled") {
    claimed = { label: "Cancelled", tone: "danger" };
  } else if (roomTask.stage === "done" || roomTask.stage === "in_review") {
    claimed = {
      label: "Submitted",
      detail: roomTask.submission?.submitted_by
        ? `by ${roomTask.submission.submitted_by}`
        : undefined,
      tone: "success",
    };
  } else if (roomTask.stage === "in_progress") {
    claimed = roomTask.paused
      ? {
          label: "Paused",
          detail: roomTask.pause_reason ?? "Paused pending context review",
          tone: "warn",
        }
      : {
          label: "In progress",
          detail: `by ${roomTask.assignee}`,
          tone: "info",
        };
  } else if (hasAckedDelivery) {
    claimed = {
      label: "Claimed",
      detail: `acked by ${roomTask.assignee}`,
      tone: "info",
    };
  } else {
    claimed = {
      label: "Unclaimed",
      detail: `waiting for ${roomTask.assignee}`,
      tone: "neutral",
    };
  }

  let verified: LifecycleBadge;
  if (
    roomTask.verification?.verdict === "accept" ||
    roomTask.stage === "done"
  ) {
    verified = {
      label: "Accepted",
      detail: roomTask.verification?.verified_by
        ? `by ${roomTask.verification.verified_by}`
        : undefined,
      tone: "success",
    };
  } else if (roomTask.verification?.verdict === "return") {
    verified = {
      label: "Returned",
      detail: roomTask.verification.verified_by
        ? `by ${roomTask.verification.verified_by}`
        : roomTask.return_reason,
      tone: "danger",
    };
  } else if (roomTask.stage === "in_review") {
    verified = {
      label: "In review",
      detail: roomTask.verifier
        ? `verifier: ${roomTask.verifier}`
        : "verifier unassigned",
      tone: "warn",
    };
  } else if (roomTask.stage === "cancelled") {
    verified = {
      label: "Skipped",
      detail: "Task cancelled",
      tone: "neutral",
    };
  } else {
    verified = {
      label: "Pending",
      detail: roomTask.verifier
        ? `verifier: ${roomTask.verifier}`
        : "verifier unassigned",
      tone: "neutral",
    };
  }

  return { created, delivery, claimed, verified };
}
