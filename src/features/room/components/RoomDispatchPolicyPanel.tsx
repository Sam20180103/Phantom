import { Button } from "@/components/ui/button";
import {
  buildConfirmPayload,
  buildDiscardPayload,
  createDispatchPolicyClient,
  type DispatchGrantStatus,
  type DispatchPolicyClient,
  type DispatchPolicyMode,
  type DispatchPolicyState,
  type DispatchPolicyTask,
  deriveTaskLifecycleStatus,
  evaluateDispatchGrant,
  filterSelectableTaskIds,
  formatExpiryTimestamp,
  isUnauthorizedPolicyError,
  type LifecycleTone,
  MAX_TEMPORARY_GRANT_TASKS,
  runDispatchPolicyMutation,
  type TaskLifecycleStatus,
} from "@/features/room/lib/dispatchPolicyApi";
import type { PrincipalV2, TaskView } from "@/features/room/lib/roomV2";
import { cn } from "@/lib/utils";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";

const TONE_CLASS: Record<LifecycleTone, string> = {
  neutral: "border-border/70 bg-muted/30 text-muted-foreground",
  info: "border-blue-500/35 bg-blue-500/10 text-blue-400",
  success: "border-emerald-500/35 bg-emerald-500/10 text-emerald-400",
  warn: "border-amber-500/35 bg-amber-500/10 text-amber-400",
  danger: "border-rose-500/40 bg-rose-500/10 text-rose-400",
};

const GRANT_BADGE_CLASS: Record<DispatchGrantStatus, string> = {
  unconfigured: "border-border/70 bg-muted/30 text-muted-foreground",
  manual: "border-border/70 bg-muted/30 text-muted-foreground",
  active: "border-emerald-500/40 bg-emerald-500/10 text-emerald-400",
  expired: "border-amber-500/40 bg-amber-500/10 text-amber-400",
  revoked: "border-rose-500/40 bg-rose-500/10 text-rose-400",
  unauthorized: "border-border/70 bg-muted/40 text-muted-foreground",
  unavailable: "border-border/70 bg-muted/40 text-muted-foreground",
};

const MODE_OPTIONS: readonly {
  mode: DispatchPolicyMode;
  title: string;
  description: string;
}[] = [
  {
    mode: "manual",
    title: "Manual",
    description: "Create and dispatch tasks one by one in Room v2 Tasks.",
  },
  {
    mode: "batch",
    title: "Batch Confirm",
    description: "Review staged tasks and batch-confirm before execution.",
  },
  {
    mode: "automatic",
    title: "Automatic",
    description:
      "Autonomously decompose, pick executors, dispatch, track, verify, and re-dispatch.",
  },
];

export type TaskLifecycleBadgesProps = {
  status: TaskLifecycleStatus;
  compact?: boolean;
  className?: string;
};

export function TaskLifecycleBadges({
  status,
  compact = false,
  className,
}: TaskLifecycleBadgesProps) {
  const items = [
    { key: "created", label: "Created", badge: status.created },
    { key: "delivery", label: "Delivery", badge: status.delivery },
    { key: "claimed", label: "Claimed", badge: status.claimed },
    { key: "verified", label: "Verified", badge: status.verified },
  ] as const;

  return (
    <ul
      aria-label="Independent task lifecycle statuses"
      className={cn(
        "m-0 grid list-none grid-cols-2 gap-1.5 p-0 sm:grid-cols-4",
        compact && "gap-1",
        className,
      )}
    >
      {items.map((item) => (
        <li
          key={item.key}
          title={
            item.badge.detail
              ? `${item.label}: ${item.badge.label} (${item.badge.detail})`
              : `${item.label}: ${item.badge.label}`
          }
          className={cn(
            "flex min-w-0 flex-col gap-0.5 rounded border px-2 py-1",
            compact && "px-1.5 py-0.5",
            TONE_CLASS[item.badge.tone],
          )}
        >
          <span className="text-[9.5px] font-medium uppercase tracking-wide opacity-75">
            {item.label}
          </span>
          <span className="truncate font-mono text-[10.5px] font-semibold">
            {item.badge.label}
          </span>
        </li>
      ))}
    </ul>
  );
}

export type RoomBatchConfirmListProps = {
  projectId: string;
  isProjectPolicy?: boolean;
  mode: DispatchPolicyMode;
  hasActiveGrant: boolean;
  tasks: readonly DispatchPolicyTask[];
  roomTasks?: Readonly<Record<string, TaskView>>;
  selectedTaskIds: readonly string[];
  canConfirm: boolean;
  busy?: boolean;
  onToggleTask: (taskId: string) => void;
  onToggleAllPending: () => void;
  onConfirmSelected: () => void;
  onDiscardSelected?: () => void;
  onOpenTask?: (taskId: string) => void;
  onOpenManualTaskForm?: () => void;
};

export function RoomBatchConfirmList({
  projectId,
  isProjectPolicy = false,
  mode,
  hasActiveGrant,
  tasks,
  roomTasks = {},
  selectedTaskIds,
  canConfirm,
  busy = false,
  onToggleTask,
  onToggleAllPending,
  onConfirmSelected,
  onDiscardSelected,
  onOpenTask,
  onOpenManualTaskForm,
}: RoomBatchConfirmListProps) {
  const pendingTasks = tasks.filter((t) => t.status === "pending");
  const dispatchedCount = tasks.length - pendingTasks.length;
  const selectedSet = new Set(selectedTaskIds);
  const selectedPendingCount = pendingTasks.filter((t) =>
    selectedSet.has(t.task_id),
  ).length;
  const allPendingSelected =
    pendingTasks.length > 0 && selectedPendingCount === pendingTasks.length;
  const lifecycleList = tasks.map((task) => ({
    task,
    roomTask: roomTasks[task.task_id],
    lifecycle: deriveTaskLifecycleStatus(roomTasks[task.task_id], task),
  }));
  const createdCount = lifecycleList.filter(
    ({ lifecycle }) =>
      lifecycle.created.label === "Created" ||
      lifecycle.created.label === "Dispatched",
  ).length;
  const deliveryAckedCount = lifecycleList.filter(
    ({ lifecycle }) => lifecycle.delivery.label === "Acked",
  ).length;
  const claimedCount = lifecycleList.filter(({ lifecycle }) =>
    ["Claimed", "In progress", "Submitted"].includes(lifecycle.claimed.label),
  ).length;
  const verifiedCount = lifecycleList.filter(
    ({ lifecycle }) => lifecycle.verified.label === "Accepted",
  ).length;

  return (
    <div className="flex flex-col gap-2.5">
      <div className="flex flex-col gap-2 rounded border border-border/60 bg-background/60 p-2.5 sm:flex-row sm:items-center sm:justify-between">
        <div className="flex min-w-0 flex-col gap-0.5 text-[11px]">
          <span className="font-medium text-foreground">
            {isProjectPolicy
              ? `Project Tasks (${tasks.length})`
              : `Approved Cards (${tasks.length}/${MAX_TEMPORARY_GRANT_TASKS})`}
          </span>
          <span className="text-muted-foreground">
            {isProjectPolicy
              ? `${dispatchedCount} dispatched · ${pendingTasks.length} pending confirmation`
              : `${dispatchedCount} dispatched · ${pendingTasks.length} pending · fixed set (no adding tasks, editing assignees, or auto-renewal)`}
          </span>
        </div>

        <div className="flex flex-wrap items-center gap-1.5">
          {mode === "batch" && (
            <>
              <Button
                type="button"
                size="sm"
                variant="outline"
                disabled={busy || !canConfirm || pendingTasks.length === 0}
                onClick={onToggleAllPending}
                className="h-8 w-full text-[11px] sm:h-7 sm:w-auto"
              >
                {allPendingSelected
                  ? "Clear selection"
                  : `Select all pending (${pendingTasks.length})`}
              </Button>
              {isProjectPolicy && onDiscardSelected && (
                <Button
                  type="button"
                  size="sm"
                  variant="outline"
                  disabled={busy || !canConfirm || selectedPendingCount === 0}
                  onClick={onDiscardSelected}
                  className="h-8 w-full border-destructive/40 text-[11px] text-destructive hover:bg-destructive/10 sm:h-7 sm:w-auto"
                >
                  Discard ({selectedPendingCount})
                </Button>
              )}
              <Button
                type="button"
                size="sm"
                disabled={busy || !canConfirm || selectedPendingCount === 0}
                onClick={onConfirmSelected}
                className="h-8 w-full text-[11px] sm:h-7 sm:w-auto"
              >
                {busy
                  ? "Confirming..."
                  : `Confirm selected (${selectedPendingCount})`}
              </Button>
            </>
          )}
          {mode === "manual" && onOpenManualTaskForm && (
            <Button
              type="button"
              size="sm"
              variant="outline"
              onClick={onOpenManualTaskForm}
              className="h-8 w-full text-[11px] sm:h-7 sm:w-auto"
            >
              Open Room v2 Task Form
            </Button>
          )}
        </div>
      </div>

      {mode === "automatic" && (
        <div
          role="status"
          className={cn(
            "flex flex-col gap-1.5 rounded border px-2.5 py-2 text-[11px]",
            hasActiveGrant
              ? "border-blue-500/35 bg-blue-500/10 text-blue-300"
              : "border-amber-500/35 bg-amber-500/10 text-amber-300",
          )}
        >
          <span>
            {hasActiveGrant
              ? isProjectPolicy
                ? "Automatic mode active: authorized coordinator agents dispatch, track, recover, and verify routine tasks without checking chat history. Monitor Created, Delivery, Claimed, and Verified states directly below."
                : "Automatic mode active: approved cards dispatch under Hub policy without checking chat history. Monitor Created, Delivery, Claimed, and Verified states directly below."
              : "Automatic mode selected, but temporary grant is inactive (expired or revoked). No automatic dispatch runs; switching mode does not grant authorization."}
          </span>
          {tasks.length > 0 && (
            <div className="flex flex-wrap gap-x-3 gap-y-0.5 font-mono text-[10.5px] opacity-90">
              <span>
                Created: {createdCount}/{tasks.length}
              </span>
              <span>
                Delivery acked: {deliveryAckedCount}/{tasks.length}
              </span>
              <span>
                Claimed: {claimedCount}/{tasks.length}
              </span>
              <span>
                Verified: {verifiedCount}/{tasks.length}
              </span>
            </div>
          )}
        </div>
      )}

      {mode === "manual" && (
        <div
          role="status"
          className="rounded border border-border/70 bg-muted/30 px-2.5 py-1.5 text-[11px] text-muted-foreground"
        >
          {isProjectPolicy
            ? "Manual mode active: autonomous agent dispatch is stopped. Create tasks manually in Room v2 Tasks, or switch to Batch Confirm / Automatic."
            : "Manual mode active: batch grant dispatch is paused. Use the Room v2 task form to dispatch tasks individually, or switch to Batch Confirm."}
        </div>
      )}

      {tasks.length === 0 ? (
        <div className="rounded border border-dashed border-border/70 p-3 text-center text-[11px] text-muted-foreground">
          {isProjectPolicy
            ? mode === "batch"
              ? "No staged tasks waiting for confirmation yet. Give a goal to a coordinator agent or the Agents orchestrator to propose a batch."
              : `No dispatched tasks recorded yet for project ${projectId}.`
            : `No approved dispatch cards configured for project ${projectId}.`}
        </div>
      ) : (
        <div className="flex flex-col gap-2">
          {lifecycleList.map(({ task, roomTask, lifecycle }) => {
            const isPending = task.status === "pending";
            const checked = isPending && selectedSet.has(task.task_id);
            const checkboxDisabled = busy || !canConfirm || !isPending;

            return (
              <div
                key={task.task_id}
                className={cn(
                  "flex min-w-0 flex-col gap-2 rounded-md border p-2.5 text-xs",
                  checked
                    ? "border-primary/60 bg-primary/5"
                    : "border-border/70 bg-card/60",
                )}
              >
                <div className="flex flex-wrap items-start justify-between gap-2">
                  <div className="flex min-w-0 flex-1 items-start gap-2">
                    {mode === "batch" && (
                      <input
                        type="checkbox"
                        aria-label={`Select ${task.task_id} for batch confirm`}
                        checked={checked}
                        disabled={checkboxDisabled}
                        onChange={() => onToggleTask(task.task_id)}
                        className="mt-0.5 h-4 w-4 shrink-0 rounded border-border accent-primary disabled:opacity-45"
                      />
                    )}
                    <div className="flex min-w-0 flex-1 flex-col gap-0.5">
                      <div className="flex flex-wrap items-center gap-1.5">
                        <span className="font-mono text-[11px] font-semibold text-primary">
                          {task.task_id}
                        </span>
                        <span className="rounded border border-border/60 bg-muted/40 px-1.5 py-0 font-mono text-[10px] text-muted-foreground">
                          {projectId}
                        </span>
                        <span
                          className={cn(
                            "rounded-full border px-1.5 py-0 text-[10px] font-medium",
                            isPending
                              ? "border-amber-500/40 bg-amber-500/10 text-amber-400"
                              : "border-emerald-500/40 bg-emerald-500/10 text-emerald-400",
                          )}
                        >
                          {task.status}
                        </span>
                      </div>
                      <p className="break-words text-[12px] font-medium text-foreground">
                        {task.goal}
                      </p>
                    </div>
                  </div>

                  {roomTask && onOpenTask && (
                    <Button
                      type="button"
                      size="sm"
                      variant="ghost"
                      onClick={() => onOpenTask(task.task_id)}
                      className="h-7 shrink-0 px-2 text-[10.5px]"
                    >
                      Inspect in Tasks
                    </Button>
                  )}
                </div>

                <div className="flex flex-col gap-1 text-[11px] text-muted-foreground">
                  <div className="flex flex-wrap gap-x-3 gap-y-0.5">
                    <span>
                      Assignee:{" "}
                      <strong className="font-mono font-medium text-foreground">
                        {task.assignee}
                      </strong>
                    </span>
                    {roomTask?.verifier && (
                      <span>
                        Verifier:{" "}
                        <strong className="font-mono font-medium text-foreground">
                          {roomTask.verifier}
                        </strong>
                      </span>
                    )}
                  </div>
                  <div className="break-words">
                    <span className="font-medium text-foreground/85">
                      Assignment reason:
                    </span>{" "}
                    <span>{task.reason || "Fixed approved grant card"}</span>
                  </div>
                  {task.scope.length > 0 && (
                    <div className="break-words">
                      <span className="font-medium text-foreground/85">
                        Scope:
                      </span>{" "}
                      <span className="font-mono text-[10.5px]">
                        {task.scope.join(", ")}
                      </span>
                    </div>
                  )}
                  {task.acceptance.length > 0 && (
                    <div className="break-words">
                      <span className="font-medium text-foreground/85">
                        Acceptance:
                      </span>{" "}
                      <span>{task.acceptance.join(" | ")}</span>
                    </div>
                  )}
                </div>

                <TaskLifecycleBadges status={lifecycle} compact />
              </div>
            );
          })}
        </div>
      )}
    </div>
  );
}

export type RoomDispatchPolicyPanelProps = {
  authorized: boolean;
  unauthorizedReason?: string;
  client?: DispatchPolicyClient;
  initialPolicy?: DispatchPolicyState | null;
  initialError?: string | null;
  skipInitialFetch?: boolean;
  roomTasks?: Readonly<Record<string, TaskView>>;
  principal?: PrincipalV2 | null;
  onOpenTask?: (taskId: string) => void;
  onOpenManualTaskForm?: () => void;
  onPolicyChange?: (policy: DispatchPolicyState) => void;
  nowMs?: number;
  compact?: boolean;
};

export function RoomDispatchPolicyPanel({
  authorized,
  unauthorizedReason,
  client,
  initialPolicy = null,
  initialError = null,
  skipInitialFetch = false,
  roomTasks = {},
  principal = null,
  onOpenTask,
  onOpenManualTaskForm,
  onPolicyChange,
  nowMs,
  compact = false,
}: RoomDispatchPolicyPanelProps) {
  const defaultClient = useMemo(() => createDispatchPolicyClient(), []);
  const apiClient = client ?? defaultClient;

  const [policy, setPolicy] = useState<DispatchPolicyState | null>(
    authorized ? initialPolicy : null,
  );
  const [hubRejectedAuth, setHubRejectedAuth] = useState(false);
  const [loading, setLoading] = useState(false);
  const [mutating, setMutating] = useState(false);
  const [error, setError] = useState<string | null>(initialError);
  const [selectedTaskIds, setSelectedTaskIds] = useState<string[]>([]);

  const loadEpochRef = useRef(0);
  const inFlightMutationRef = useRef(false);

  const effectiveAuthorized = authorized && !hubRejectedAuth;
  const effectivePolicy = effectiveAuthorized ? policy : null;

  const expires = effectivePolicy?.expires_at_ms;
  const [, refreshClock] = useState(0);
  useEffect(() => {
    if (!expires || nowMs !== undefined || expires <= Date.now()) return;
    const timer = setTimeout(
      () => refreshClock(Date.now()),
      expires - Date.now() + 1,
    );
    return () => clearTimeout(timer);
  }, [expires, nowMs]);

  const reloadPolicy = useCallback(async () => {
    if (!authorized) {
      setPolicy(null);
      setSelectedTaskIds([]);
      return;
    }
    const epoch = ++loadEpochRef.current;
    setLoading(true);
    setError(null);
    try {
      const next = await apiClient.getPolicy();
      if (epoch !== loadEpochRef.current) return;
      setHubRejectedAuth(false);
      setPolicy(next);
      setSelectedTaskIds([]);
      onPolicyChange?.(next);
    } catch (err) {
      if (epoch !== loadEpochRef.current) return;
      const msg = err instanceof Error ? err.message : String(err);
      if (isUnauthorizedPolicyError(err)) {
        setHubRejectedAuth(true);
        setPolicy(null);
        setSelectedTaskIds([]);
      }
      setError(msg);
    } finally {
      if (epoch === loadEpochRef.current) {
        setLoading(false);
      }
    }
  }, [authorized, apiClient, onPolicyChange]);

  useEffect(() => {
    if (!authorized) {
      loadEpochRef.current += 1;
      setPolicy(null);
      setSelectedTaskIds([]);
      setHubRejectedAuth(false);
      return;
    }
    if (skipInitialFetch) return;
    void reloadPolicy();
  }, [authorized, skipInitialFetch, reloadPolicy]);

  const effectiveNowMs = nowMs ?? Date.now();
  const grant = evaluateDispatchGrant(effectivePolicy, {
    authorized: effectiveAuthorized,
    nowMs: effectiveNowMs,
    unauthorizedReason: hubRejectedAuth
      ? (error ?? "Hub rejected authorization for dispatch policy.")
      : unauthorizedReason,
  });

  const expiry = formatExpiryTimestamp(
    effectivePolicy?.expires_at_ms ?? null,
    effectiveNowMs,
  );

  const runMutation = async (
    payload: Parameters<DispatchPolicyClient["mutateAndReload"]>[0],
  ) => {
    if (
      !effectiveAuthorized ||
      !effectivePolicy ||
      inFlightMutationRef.current
    ) {
      return;
    }
    inFlightMutationRef.current = true;
    setMutating(true);
    setError(null);
    try {
      const result = await runDispatchPolicyMutation(apiClient, payload);
      if (result.ok) {
        setHubRejectedAuth(false);
        setPolicy(result.policy);
        setSelectedTaskIds([]);
        onPolicyChange?.(result.policy);
      } else {
        if (result.reloadedPolicy) {
          setHubRejectedAuth(false);
          setPolicy(result.reloadedPolicy);
          setSelectedTaskIds([]);
          onPolicyChange?.(result.reloadedPolicy);
        } else if (result.unauthorized) {
          setHubRejectedAuth(true);
          setPolicy(null);
          setSelectedTaskIds([]);
        }
        setError(result.error);
      }
    } finally {
      inFlightMutationRef.current = false;
      setMutating(false);
    }
  };

  const handleModeChange = (nextMode: DispatchPolicyMode) => {
    if (!effectivePolicy || effectivePolicy.mode === nextMode) return;
    if (!grant.canChangeMode) return;
    void runMutation({
      action: "mode",
      project_id: effectivePolicy.project_id,
      grant_revision: effectivePolicy.grant_revision,
      mode: nextMode,
    });
  };

  const handleRevoke = () => {
    if (!effectivePolicy || !grant.canRevoke) return;
    void runMutation({
      action: "revoke",
      project_id: effectivePolicy.project_id,
      grant_revision: effectivePolicy.grant_revision,
    });
  };

  const handleToggleTask = (taskId: string) => {
    if (!effectivePolicy) return;
    setSelectedTaskIds((prev) => {
      const validPrev = filterSelectableTaskIds(effectivePolicy, prev);
      if (validPrev.includes(taskId)) {
        return validPrev.filter((id) => id !== taskId);
      }
      return filterSelectableTaskIds(effectivePolicy, [...validPrev, taskId]);
    });
  };

  const handleToggleAllPending = () => {
    if (!effectivePolicy) return;
    const allPending = effectivePolicy.tasks
      .filter((t) => t.status === "pending")
      .map((t) => t.task_id);
    const validSelected = filterSelectableTaskIds(
      effectivePolicy,
      selectedTaskIds,
    );
    if (validSelected.length === allPending.length) {
      setSelectedTaskIds([]);
    } else {
      setSelectedTaskIds(allPending);
    }
  };

  const handleCoordinatorChange = (nextCoordinator: string) => {
    if (!effectivePolicy || effectivePolicy.coordinator === nextCoordinator) {
      return;
    }
    if (!grant.canChangeMode) return;
    void runMutation({
      action: "coordinator",
      project_id: effectivePolicy.project_id,
      grant_revision: effectivePolicy.grant_revision,
      coordinator: nextCoordinator,
    });
  };

  const handleConfirmSelected = () => {
    if (!effectivePolicy || !grant.canConfirm) return;
    const payload = buildConfirmPayload(effectivePolicy, selectedTaskIds);
    if (!payload) return;
    void runMutation(payload);
  };

  const handleDiscardSelected = () => {
    if (!effectivePolicy || !grant.canConfirm) return;
    const payload = buildDiscardPayload(effectivePolicy, selectedTaskIds);
    if (!payload) return;
    void runMutation(payload);
  };

  const isProjectPolicy = effectivePolicy?.grant_type === "project";
  const defaultsOnly = grant.status === "unconfigured";
  const busy = loading || mutating;
  const activeMode = effectivePolicy?.mode ?? null;

  return (
    <section
      aria-label="Room Collaboration and Dispatch Policy"
      className={cn(
        "flex min-w-0 flex-col gap-3 rounded-lg border border-border/60 bg-card/40 text-xs",
        compact ? "p-2.5" : "p-3.5",
      )}
    >
      <div className="flex flex-wrap items-start justify-between gap-2 border-b border-border/50 pb-2.5">
        <div className="flex min-w-0 flex-col gap-0.5">
          <span className="font-medium text-foreground">
            Collaboration Policy &amp; Batch Confirmation
          </span>
          <span className="break-words text-[11px] text-muted-foreground">
            {grant.detail}
          </span>
        </div>

        <div className="flex flex-wrap items-center gap-1.5">
          <span
            className={cn(
              "inline-flex items-center rounded-full border px-2 py-0.5 text-[10.5px] font-medium",
              GRANT_BADGE_CLASS[grant.status],
            )}
          >
            {grant.label}
          </span>
          <Button
            type="button"
            size="sm"
            variant="ghost"
            disabled={busy || !authorized}
            onClick={() => void reloadPolicy()}
            className="h-7 px-2 text-[11px]"
          >
            {loading ? "Loading..." : "Refresh"}
          </Button>
        </div>
      </div>

      {error && (
        <div
          role="alert"
          className="flex flex-wrap items-center justify-between gap-2 rounded border border-destructive/40 bg-destructive/10 px-2.5 py-1.5 text-[11px] text-destructive"
        >
          <span className="min-w-0 break-words">{error}</span>
          {authorized && (
            <Button
              type="button"
              size="sm"
              variant="outline"
              disabled={busy}
              onClick={() => void reloadPolicy()}
              className="h-6 shrink-0 border-destructive/40 px-2 text-[10.5px] text-destructive hover:bg-destructive/10"
            >
              Retry
            </Button>
          )}
        </div>
      )}

      {defaultsOnly ? (
        <div className="break-all text-muted-foreground">
          Workspace{" "}
          <span className="font-mono text-foreground">
            {effectivePolicy?.project_id}
          </span>
        </div>
      ) : (
        <div className="grid grid-cols-1 gap-2 rounded border border-border/60 bg-background/60 p-2.5 sm:grid-cols-3">
          <div className="flex min-w-0 flex-col gap-0.5">
            <span className="text-[10px] font-medium uppercase tracking-wide text-muted-foreground">
              Project
            </span>
            <span className="truncate font-mono text-[11.5px] font-medium text-foreground">
              {effectivePolicy?.project_id ?? "Unavailable"}
            </span>
            {effectivePolicy && (
              <span
                title={`grant_revision: ${effectivePolicy.grant_revision}`}
                className="truncate font-mono text-[10px] text-muted-foreground"
              >
                rev {effectivePolicy.grant_revision}
              </span>
            )}
          </div>

          <div className="flex min-w-0 flex-col gap-0.5">
            <span className="text-[10px] font-medium uppercase tracking-wide text-muted-foreground">
              Coordinator
            </span>
            {isProjectPolicy &&
            effectivePolicy &&
            (effectivePolicy.coordinators?.length ?? 0) > 0 ? (
              <select
                aria-label="Project coordinator"
                disabled={busy || !grant.canChangeMode}
                value={effectivePolicy.coordinator}
                onChange={(e) => handleCoordinatorChange(e.target.value)}
                className="h-6 rounded border border-border/60 bg-background px-1.5 font-mono text-[11px] text-foreground outline-none focus:border-primary/50 disabled:opacity-50"
              >
                <option value="">Any admin agent</option>
                {effectivePolicy.coordinators?.map((c) => (
                  <option key={c} value={c}>
                    {c}
                  </option>
                ))}
              </select>
            ) : (
              <span className="truncate font-mono text-[11.5px] text-foreground">
                {effectivePolicy?.coordinator ||
                  (isProjectPolicy ? "Any admin agent" : "Unavailable")}
              </span>
            )}
          </div>

          <div className="flex min-w-0 flex-col gap-0.5">
            <span className="text-[10px] font-medium uppercase tracking-wide text-muted-foreground">
              {isProjectPolicy ? "Authorization" : "Grant Window"}
            </span>
            <span
              title={
                isProjectPolicy ? "Project-level Hub policy" : expiry.absolute
              }
              className="truncate font-mono text-[11px] text-foreground"
            >
              {isProjectPolicy
                ? activeMode === "manual"
                  ? "Stopped (Manual)"
                  : "Project-level (Active)"
                : effectivePolicy
                  ? expiry.relative
                  : "Disabled"}
            </span>
            {!isProjectPolicy &&
              effectivePolicy &&
              expiry.absolute !== "Not set" && (
                <span className="truncate font-mono text-[10px] text-muted-foreground">
                  {expiry.absolute}
                </span>
              )}
          </div>
        </div>
      )}
      <div className="flex flex-col gap-1.5">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <span className="text-[11px] font-medium text-foreground">
            {defaultsOnly ? "Default Dispatch Mode" : "Dispatch Mode"}
          </span>
          <span className="text-[10.5px] text-muted-foreground">
            {defaultsOnly
              ? "Saved on this Hub for the next grant."
              : isProjectPolicy
                ? "Takes effect immediately. Switch back to Manual to stop."
                : "Switching mode does not grant new permissions."}
          </span>
        </div>

        <fieldset
          aria-label="Dispatch collaboration mode"
          className="m-0 grid grid-cols-1 gap-1.5 border-0 p-0 sm:grid-cols-3"
        >
          {MODE_OPTIONS.map((opt) => {
            const selected = activeMode === opt.mode;
            const disabled = busy || !grant.canChangeMode;
            return (
              <button
                key={opt.mode}
                type="button"
                aria-pressed={selected}
                disabled={disabled}
                onClick={() => handleModeChange(opt.mode)}
                className={cn(
                  "flex min-w-0 flex-col gap-0.5 rounded-md border p-2 text-left transition-colors disabled:cursor-not-allowed disabled:opacity-50",
                  selected
                    ? "border-primary bg-primary/10 text-foreground"
                    : "border-border/70 bg-background/60 text-muted-foreground hover:bg-card hover:text-foreground",
                )}
              >
                <span className="text-[11.5px] font-medium text-foreground">
                  {opt.title}
                </span>
                <span className="break-words text-[10.5px] leading-snug text-muted-foreground">
                  {opt.description}
                </span>
              </button>
            );
          })}
        </fieldset>
      </div>

      {!defaultsOnly && (
        <div className="flex flex-col gap-2 rounded border border-border/60 bg-background/50 p-2.5 sm:flex-row sm:items-center sm:justify-between">
          <div className="flex min-w-0 flex-col gap-0.5 text-[11px]">
            <span className="font-medium text-foreground">
              Authorization Control
            </span>
            <span className="break-words text-muted-foreground">
              {!effectiveAuthorized
                ? "Disabled until authenticated as a same-origin Hub admin."
                : !effectivePolicy
                  ? "Waiting for Hub policy."
                  : isProjectPolicy
                    ? activeMode === "manual"
                      ? "Agent auto-dispatch is stopped. Select Batch Confirm or Automatic above to activate."
                      : `Project policy active${principal ? ` · Hub admin: ${principal.principal_id}` : ""}. Switch to Manual at any time to stop agent dispatch immediately.`
                    : grant.status === "revoked"
                      ? "Grant revoked. No further temporary dispatch is allowed."
                      : grant.status === "expired"
                        ? "Grant expired. Auto-renewal is disabled."
                        : `Active grant${principal ? ` · Room v2 principal: ${principal.principal_id}` : ""}. Revoke immediately to stop temporary dispatch.`}
            </span>
          </div>

          <Button
            type="button"
            size="sm"
            variant="outline"
            disabled={busy || !grant.canRevoke}
            onClick={handleRevoke}
            className="h-8 w-full shrink-0 border-destructive/40 text-[11px] text-destructive hover:bg-destructive/10 disabled:opacity-45 sm:h-7 sm:w-auto"
          >
            {mutating && grant.canRevoke
              ? "Updating..."
              : isProjectPolicy
                ? activeMode === "manual"
                  ? "Stopped"
                  : "Stop (Manual)"
                : grant.status === "revoked"
                  ? "Revoked"
                  : grant.status === "expired"
                    ? "Expired"
                    : "Revoke grant"}
          </Button>
        </div>
      )}
      {!effectiveAuthorized ? (
        <div
          aria-disabled="true"
          className="rounded border border-dashed border-border/70 bg-muted/20 p-3 text-[11px] text-muted-foreground"
        >
          Dispatch policy controls and batch task confirmation are disabled
          because this session is not authorized as a same-origin Hub admin.
        </div>
      ) : defaultsOnly ? (
        onOpenManualTaskForm && (
          <Button
            type="button"
            variant="outline"
            onClick={onOpenManualTaskForm}
          >
            Open manual task form
          </Button>
        )
      ) : effectivePolicy ? (
        <>
          <RoomBatchConfirmList
            projectId={effectivePolicy.project_id}
            isProjectPolicy={isProjectPolicy}
            mode={effectivePolicy.mode}
            hasActiveGrant={grant.hasActiveGrant}
            tasks={effectivePolicy.tasks}
            roomTasks={roomTasks}
            selectedTaskIds={selectedTaskIds}
            canConfirm={grant.canConfirm}
            busy={busy}
            onToggleTask={handleToggleTask}
            onToggleAllPending={handleToggleAllPending}
            onConfirmSelected={handleConfirmSelected}
            onDiscardSelected={
              isProjectPolicy ? handleDiscardSelected : undefined
            }
            onOpenTask={onOpenTask}
            onOpenManualTaskForm={onOpenManualTaskForm}
          />
          {isProjectPolicy &&
            effectivePolicy.recent_audit &&
            effectivePolicy.recent_audit.length > 0 && (
              <details className="rounded border border-border/60 bg-background/40 px-2.5 py-1.5 text-[11px]">
                <summary className="cursor-pointer font-medium text-muted-foreground hover:text-foreground">
                  Recent dispatch audit ({effectivePolicy.recent_audit.length})
                </summary>
                <ul className="mt-1.5 flex flex-col gap-1 font-mono text-[10.5px] text-muted-foreground">
                  {effectivePolicy.recent_audit.slice(0, 10).map((entry) => (
                    <li
                      key={entry.id}
                      className="flex flex-wrap items-center gap-x-2 gap-y-0.5"
                    >
                      <span className="text-foreground">{entry.action}</span>
                      <span>by {entry.actor}</span>
                      {entry.task_id && (
                        <span className="text-primary">{entry.task_id}</span>
                      )}
                    </li>
                  ))}
                </ul>
              </details>
            )}
        </>
      ) : (
        <div className="rounded border border-dashed border-border/70 p-3 text-center text-[11px] text-muted-foreground">
          {loading
            ? "Loading dispatch policy from Hub..."
            : "No active dispatch policy returned by Hub."}
        </div>
      )}
    </section>
  );
}
