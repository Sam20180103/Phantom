import { TaskLifecycleBadges } from "@/features/room/components/RoomDispatchPolicyPanel";
import { deriveTaskLifecycleStatus } from "@/features/room/lib/dispatchPolicyApi";
import {
  type AgentTelemetryView,
  buildCollaborationArbitrateCommand,
  buildCollaborationRevealCommand,
  buildDeliveryReconcileCommand,
  buildTaskCreateCommand,
  buildTaskReassignCommand,
  buildTaskResumeCommand,
  buildTaskSetVerifierCommand,
  buildTaskVerifyCommand,
  type CollaborationMode,
  type CollaborationView,
  canArbitrateTask,
  canManualResendDelivery,
  canReassignTask,
  canResumeTask,
  canRevealBlindReview,
  canSetVerifier,
  canVerifyTask,
  type DeliveryView,
  formatCheckEntry,
  formatRoomV2Error,
  isMessageLinkedToTask,
  isRoomV2WriteOk,
  type PrincipalV2,
  pickDefaultAssignee,
  type RoomV2Command,
  type RoomV2WriteResponse,
  type ScheduleRecommendationView,
  type SourceMessageRef,
  shortenDeliveryId,
  sourceMessageKey,
  type TaskView,
} from "@/features/room/lib/roomV2";
import { cn } from "@/lib/utils";
import { useEffect, useMemo, useRef, useState } from "react";

export type DraftSourceMessage = {
  ref: SourceMessageRef;
  previewText: string;
  assignee?: string;
  scope?: string;
  acceptance?: string;
};

type Props = {
  roomId: string;
  workspaceId: string;
  tasks: TaskView[];
  principal: PrincipalV2 | null;
  assignees: string[];
  telemetry?: AgentTelemetryView[];
  lastError?: string | null;
  draftSourceMessage?: DraftSourceMessage | null;
  onClearDraftSource?: () => void;
  focusedTaskId?: string | null;
  canViewMessage?: (ref: SourceMessageRef) => boolean;
  onJumpToMessage?: (ref: SourceMessageRef) => void;
  onRequestSchedule?: (
    taskId: string,
  ) => Promise<ScheduleRecommendationView | null>;
  onDispatch: (
    cmd: RoomV2Command,
  ) => Promise<RoomV2WriteResponse | null | undefined>;
};

const STAGE_STYLE: Record<TaskView["stage"], string> = {
  open: "bg-amber-500/15 text-amber-400 border-amber-500/30",
  in_progress: "bg-blue-500/15 text-blue-400 border-blue-500/30",
  in_review: "bg-purple-500/15 text-purple-300 border-purple-500/30",
  done: "bg-emerald-500/15 text-emerald-400 border-emerald-500/30",
  cancelled: "bg-rose-500/15 text-rose-400 border-rose-500/30",
};

const DELIVERY_STYLE: Record<DeliveryView["state"], string> = {
  registered: "text-muted-foreground",
  peer_stored: "text-amber-400",
  injected: "text-blue-400",
  acked: "text-emerald-400",
  unknown: "text-rose-400 font-semibold",
};

export type TaskStatusFilter = "active" | "all" | "done";

export function isClosedTask(task: TaskView): boolean {
  return task.stage === "done" || task.stage === "cancelled";
}

export function resolveCurrentHumanId(
  principal: PrincipalV2 | null,
): string | null {
  if (!principal) return null;
  if (principal.kind === "human") return principal.principal_id;
  return principal.bound_human ?? null;
}

export function buildVerifierSuggestions(
  assignees: readonly string[],
  principal: PrincipalV2 | null,
): string[] {
  const suggestions: string[] = [];
  const humanId = resolveCurrentHumanId(principal);
  if (humanId) {
    suggestions.push(humanId);
  }
  for (const id of assignees) {
    if (!suggestions.includes(id)) {
      suggestions.push(id);
    }
  }
  return suggestions;
}

export function resolveTaskFilter(
  tasks: readonly TaskView[],
  override: TaskStatusFilter | null,
  focusedTaskId?: string | null,
): TaskStatusFilter {
  if (override) return override;
  if (focusedTaskId) {
    const focused = tasks.find((t) => t.task_id === focusedTaskId);
    if (focused && isClosedTask(focused)) {
      return "all";
    }
  }
  return tasks.some((t) => !isClosedTask(t)) ? "active" : "all";
}

export function filterTasksByStatus(
  tasks: readonly TaskView[],
  filter: TaskStatusFilter,
): TaskView[] {
  if (filter === "active") return tasks.filter((t) => !isClosedTask(t));
  if (filter === "done") return tasks.filter((t) => isClosedTask(t));
  return [...tasks];
}

export function isTaskCardExpanded(
  task: TaskView,
  expandedTaskIds: Readonly<Record<string, boolean>>,
  focusedTaskId?: string | null,
): boolean {
  const explicit = expandedTaskIds[task.task_id];
  if (explicit !== undefined) return explicit;
  return focusedTaskId === task.task_id;
}

function ChevronIcon({ expanded }: { expanded: boolean }) {
  return (
    <svg
      aria-hidden="true"
      viewBox="0 0 12 12"
      className={cn(
        "h-3 w-3 shrink-0 text-muted-foreground transition-transform",
        expanded && "rotate-90",
      )}
      fill="none"
      stroke="currentColor"
      strokeWidth="1.5"
      strokeLinecap="round"
      strokeLinejoin="round"
    >
      <path d="M4.5 2.5L8 6L4.5 9.5" />
    </svg>
  );
}

function parseList(raw: string): string[] {
  return raw
    .split(/[\n,]/)
    .map((s) => s.trim())
    .filter(Boolean);
}

export function taskDraftFromMessage(
  ref: SourceMessageRef,
  text: string,
  assignee: string | undefined,
  room: string,
  saved?: unknown,
): DraftSourceMessage {
  const draft: DraftSourceMessage = {
    ref,
    previewText: text.slice(0, 160),
    assignee,
  };
  if (!saved || typeof saved !== "object" || !assignee) return draft;
  const data = saved as Record<string, unknown>;
  if (data.room !== room || data.assignee !== assignee) return draft;
  const validList = (list: unknown): list is string[] =>
    Array.isArray(list) &&
    list.length > 0 &&
    list.every(
      (item) =>
        typeof item === "string" && item.trim() && !/[,\r\n]/.test(item),
    );
  if (
    typeof data.goal !== "string" ||
    !data.goal.trim() ||
    !validList(data.scope) ||
    !validList(data.acceptance)
  )
    return draft;
  return {
    ...draft,
    previewText: data.goal,
    scope: data.scope.join(", "),
    acceptance: data.acceptance.join(", "),
  };
}

export function RoomV2TaskList({
  roomId,
  workspaceId,
  tasks,
  principal,
  assignees,
  telemetry = [],
  lastError,
  draftSourceMessage,
  onClearDraftSource,
  focusedTaskId,
  canViewMessage,
  onJumpToMessage,
  onRequestSchedule,
  onDispatch,
}: Props) {
  const currentHumanId = resolveCurrentHumanId(principal);
  const defaultAssignee = useMemo(
    () => pickDefaultAssignee(assignees, telemetry, currentHumanId),
    [assignees, telemetry, currentHumanId],
  );
  const verifierSuggestions = useMemo(
    () => buildVerifierSuggestions(assignees, principal),
    [assignees, principal],
  );

  const [creating, setCreating] = useState(Boolean(draftSourceMessage));
  const [goal, setGoal] = useState(draftSourceMessage?.previewText ?? "");
  const [assigneeInput, setAssigneeInput] = useState("");
  const [assigneeTouched, setAssigneeTouched] = useState(false);
  const assignee = assigneeTouched
    ? assigneeInput
    : (draftSourceMessage?.assignee ?? defaultAssignee);
  const [verifier, setVerifier] = useState(
    draftSourceMessage &&
      principal?.kind === "human" &&
      principal.scopes.includes("task:verify")
      ? principal.principal_id
      : "",
  );
  const [scope, setScope] = useState(draftSourceMessage?.scope ?? "");
  const [acceptance, setAcceptance] = useState(
    draftSourceMessage?.acceptance ?? "",
  );
  const [collabMode, setCollabMode] = useState<CollaborationMode>("solo");
  const [collabDetail, setCollabDetail] = useState("");
  const [sourceMessage, setSourceMessage] = useState<SourceMessageRef | null>(
    draftSourceMessage?.ref ?? null,
  );
  const [createError, setCreateError] = useState<string | null>(null);
  const [busyId, setBusyId] = useState<string | null>(null);
  const inFlightRef = useRef<Set<string>>(new Set());
  const lastFocusedAppliedRef = useRef<string | null>(null);
  const [filterOverride, setFilterOverride] = useState<TaskStatusFilter | null>(
    null,
  );
  const [expandedTaskIds, setExpandedTaskIds] = useState<
    Record<string, boolean>
  >({});
  const [editingVerifierByTask, setEditingVerifierByTask] = useState<
    Record<string, boolean>
  >({});
  const [scheduleByTask, setScheduleByTask] = useState<
    Record<string, ScheduleRecommendationView>
  >({});
  const [arbSelectedByTask, setArbSelectedByTask] = useState<
    Record<string, string>
  >({});
  const [arbMissingByTask, setArbMissingByTask] = useState<
    Record<string, string>
  >({});
  const [arbRationaleByTask, setArbRationaleByTask] = useState<
    Record<string, string>
  >({});

  useEffect(() => {
    if (!draftSourceMessage) return;
    setCreating(true);
    setSourceMessage(draftSourceMessage.ref);
    setGoal((prev) =>
      prev.trim() ? prev : draftSourceMessage.previewText.slice(0, 160),
    );
    setCreateError(null);
  }, [draftSourceMessage]);

  useEffect(() => {
    if (!focusedTaskId) {
      lastFocusedAppliedRef.current = null;
      return;
    }
    if (lastFocusedAppliedRef.current === focusedTaskId) return;
    const target = tasks.find((t) => t.task_id === focusedTaskId);
    if (!target) return;
    lastFocusedAppliedRef.current = focusedTaskId;
    setExpandedTaskIds((prev) =>
      prev[focusedTaskId] ? prev : { ...prev, [focusedTaskId]: true },
    );
    setFilterOverride((prev) => {
      if (prev === "active" && isClosedTask(target)) return "all";
      if (prev === "done" && !isClosedTask(target)) return "all";
      return prev;
    });
  }, [focusedTaskId, tasks]);

  const activeCount = useMemo(
    () => tasks.filter((t) => !isClosedTask(t)).length,
    [tasks],
  );
  const doneCount = tasks.length - activeCount;
  const activeFilter = resolveTaskFilter(tasks, filterOverride, focusedTaskId);
  const visibleTasks = useMemo(
    () => filterTasksByStatus(tasks, activeFilter),
    [tasks, activeFilter],
  );

  function toggleTaskCard(task: TaskView) {
    setExpandedTaskIds((prev) => {
      const currentlyExpanded = isTaskCardExpanded(task, prev, focusedTaskId);
      return { ...prev, [task.task_id]: !currentlyExpanded };
    });
  }

  const [evidenceByTask, setEvidenceByTask] = useState<Record<string, string>>(
    {},
  );
  const [reasonByTask, setReasonByTask] = useState<Record<string, string>>({});
  const [verifierByTask, setVerifierByTask] = useState<Record<string, string>>(
    {},
  );
  const [taskErrorById, setTaskErrorById] = useState<Record<string, string>>(
    {},
  );

  const missingScope = parseList(scope).length === 0;
  const missingAcceptance = parseList(acceptance).length === 0;
  const canCreate = Boolean(principal?.scopes.includes("task:write"));
  const sameExecutorAndVerifier =
    verifier.trim().length > 0 && verifier.trim() === assignee.trim();
  const existingTasksForSource = sourceMessage
    ? tasks.filter((t) => isMessageLinkedToTask(t, sourceMessage))
    : [];

  async function handleCreate() {
    const trimmedGoal = goal.trim();
    const trimmedAssignee = assignee.trim();
    const trimmedVerifier = verifier.trim();
    if (!trimmedGoal || !trimmedAssignee || missingScope || missingAcceptance)
      return;
    if (trimmedVerifier && trimmedVerifier === trimmedAssignee) {
      setCreateError("Verifier must be different from assignee.");
      return;
    }
    if (inFlightRef.current.has("create")) return;
    inFlightRef.current.add("create");

    setBusyId("create");
    setCreateError(null);
    try {
      const taskId = `T-${Date.now().toString(36).toUpperCase()}`;
      let collaboration: CollaborationView | undefined;
      if (collabMode === "blind_review") {
        const reviewers = parseList(collabDetail);
        if (reviewers.length === 0) {
          setCreateError("Blind review requires at least one reviewer.");
          return;
        }
        collaboration = {
          mode: "blind_review",
          blind_group: `grp-${taskId}`,
          reviewers,
        };
      } else if (collabMode === "sharded") {
        const items = parseList(collabDetail);
        if (items.length === 0) {
          setCreateError("Sharded mode requires at least one shard ID.");
          return;
        }
        collaboration = {
          mode: "sharded",
          shards: items.map((s) => ({ shard_id: s, input_scope: s })),
        };
      } else if (collabMode === "unified_arbiter") {
        const arb = collabDetail.trim();
        if (!arb) {
          setCreateError("Unified arbiter mode requires an arbiter principal.");
          return;
        }
        collaboration = {
          mode: "unified_arbiter",
          arbiter: arb,
          candidates: [
            { candidate_id: "primary", rev: "HEAD", summary: trimmedGoal },
          ],
        };
      }
      const res = await onDispatch(
        buildTaskCreateCommand({
          roomId,
          taskId,
          workspaceId,
          goal: trimmedGoal,
          assignee: trimmedAssignee,
          verifier: trimmedVerifier || undefined,
          scope: parseList(scope),
          acceptance: parseList(acceptance),
          sourceMessage: sourceMessage ?? undefined,
          collaboration,
        }),
      );
      if (isRoomV2WriteOk(res)) {
        setGoal("");
        setAssigneeInput("");
        setAssigneeTouched(false);
        setVerifier("");
        setScope("");
        setAcceptance("");
        setCollabMode("solo");
        setCollabDetail("");
        setSourceMessage(null);
        onClearDraftSource?.();
        setCreateError(null);
        setCreating(false);
      } else {
        setCreateError(
          formatRoomV2Error(
            res?.result,
            lastError ?? "Failed to create task. Inputs preserved.",
          ),
        );
      }
    } catch (e) {
      setCreateError(e instanceof Error ? e.message : "Failed to create task.");
    } finally {
      inFlightRef.current.delete("create");
      setBusyId(null);
    }
  }

  async function handleReconcile(task: TaskView, delivery: DeliveryView) {
    if (inFlightRef.current.has(delivery.delivery_id)) return;
    inFlightRef.current.add(delivery.delivery_id);
    setBusyId(delivery.delivery_id);
    setTaskErrorById((prev) => {
      const next = { ...prev };
      delete next[task.task_id];
      return next;
    });
    try {
      const res = await onDispatch(
        buildDeliveryReconcileCommand({
          roomId,
          taskId: task.task_id,
          expectedVersion: task.version,
          deliveryId: delivery.delivery_id,
        }),
      );
      if (!isRoomV2WriteOk(res)) {
        setTaskErrorById((prev) => ({
          ...prev,
          [task.task_id]: formatRoomV2Error(
            res?.result,
            lastError ?? "Reconcile failed.",
          ),
        }));
      }
    } finally {
      inFlightRef.current.delete(delivery.delivery_id);
      setBusyId(null);
    }
  }

  async function handleSetVerifier(task: TaskView) {
    const nextVerifier = (verifierByTask[task.task_id] ?? "").trim();
    if (!nextVerifier) {
      setTaskErrorById((prev) => ({
        ...prev,
        [task.task_id]: "Verifier ID is required.",
      }));
      return;
    }
    if (
      nextVerifier === task.assignee ||
      task.participants.includes(nextVerifier)
    ) {
      setTaskErrorById((prev) => ({
        ...prev,
        [task.task_id]: "Verifier cannot be an executor of this task.",
      }));
      return;
    }

    const opKey = `verifier:${task.task_id}`;
    if (inFlightRef.current.has(opKey)) return;
    inFlightRef.current.add(opKey);
    setBusyId(opKey);
    setTaskErrorById((prev) => {
      const next = { ...prev };
      delete next[task.task_id];
      return next;
    });
    try {
      const res = await onDispatch(
        buildTaskSetVerifierCommand({
          roomId,
          taskId: task.task_id,
          expectedVersion: task.version,
          verifier: nextVerifier,
        }),
      );
      if (isRoomV2WriteOk(res)) {
        setVerifierByTask((prev) => {
          const next = { ...prev };
          delete next[task.task_id];
          return next;
        });
        setEditingVerifierByTask((prev) => {
          const next = { ...prev };
          delete next[task.task_id];
          return next;
        });
      } else {
        setTaskErrorById((prev) => ({
          ...prev,
          [task.task_id]: formatRoomV2Error(
            res?.result,
            lastError ?? "Failed to set verifier.",
          ),
        }));
      }
    } catch (e) {
      setTaskErrorById((prev) => ({
        ...prev,
        [task.task_id]:
          e instanceof Error ? e.message : "Failed to set verifier.",
      }));
    } finally {
      inFlightRef.current.delete(opKey);
      setBusyId(null);
    }
  }

  async function handleVerify(task: TaskView, verdict: "accept" | "return") {
    const evidence = parseList(evidenceByTask[task.task_id] ?? "");
    const reason = (reasonByTask[task.task_id] ?? "").trim();

    if (evidence.length === 0) {
      setTaskErrorById((prev) => ({
        ...prev,
        [task.task_id]: "Verification evidence is required.",
      }));
      return;
    }
    if (verdict === "return" && !reason) {
      setTaskErrorById((prev) => ({
        ...prev,
        [task.task_id]: "Return reason is required when returning a task.",
      }));
      return;
    }

    const opKey = `verify:${task.task_id}`;
    if (inFlightRef.current.has(opKey)) return;
    inFlightRef.current.add(opKey);
    setBusyId(opKey);
    setTaskErrorById((prev) => {
      const next = { ...prev };
      delete next[task.task_id];
      return next;
    });
    try {
      const res = await onDispatch(
        buildTaskVerifyCommand({
          roomId,
          taskId: task.task_id,
          expectedVersion: task.version,
          verdict,
          evidence,
          reason: verdict === "return" ? reason : undefined,
        }),
      );
      if (isRoomV2WriteOk(res)) {
        setEvidenceByTask((prev) => {
          const next = { ...prev };
          delete next[task.task_id];
          return next;
        });
        setReasonByTask((prev) => {
          const next = { ...prev };
          delete next[task.task_id];
          return next;
        });
      } else {
        setTaskErrorById((prev) => ({
          ...prev,
          [task.task_id]: formatRoomV2Error(
            res?.result,
            lastError ?? "Verification failed.",
          ),
        }));
      }
    } catch (e) {
      setTaskErrorById((prev) => ({
        ...prev,
        [task.task_id]: e instanceof Error ? e.message : "Verification failed.",
      }));
    } finally {
      inFlightRef.current.delete(opKey);
      setBusyId(null);
    }
  }

  async function handleResume(task: TaskView) {
    const opKey = `resume:${task.task_id}`;
    if (inFlightRef.current.has(opKey)) return;
    inFlightRef.current.add(opKey);
    setBusyId(opKey);
    setTaskErrorById((prev) => {
      const next = { ...prev };
      delete next[task.task_id];
      return next;
    });
    try {
      const res = await onDispatch(
        buildTaskResumeCommand({
          roomId,
          taskId: task.task_id,
          expectedVersion: task.version,
          reason: "Reviewed context diff and resumed",
        }),
      );
      if (!isRoomV2WriteOk(res)) {
        setTaskErrorById((prev) => ({
          ...prev,
          [task.task_id]: formatRoomV2Error(
            res?.result,
            lastError ?? "Resume failed.",
          ),
        }));
      }
    } finally {
      inFlightRef.current.delete(opKey);
      setBusyId(null);
    }
  }

  async function handleReveal(task: TaskView) {
    const opKey = `reveal:${task.task_id}`;
    if (inFlightRef.current.has(opKey)) return;
    inFlightRef.current.add(opKey);
    setBusyId(opKey);
    try {
      const res = await onDispatch(
        buildCollaborationRevealCommand({
          roomId,
          taskId: task.task_id,
          expectedVersion: task.version,
          reason: "Blind review completed",
        }),
      );
      if (!isRoomV2WriteOk(res)) {
        setTaskErrorById((prev) => ({
          ...prev,
          [task.task_id]: formatRoomV2Error(
            res?.result,
            lastError ?? "Reveal failed.",
          ),
        }));
      }
    } finally {
      inFlightRef.current.delete(opKey);
      setBusyId(null);
    }
  }

  async function handleArbitrate(task: TaskView) {
    const declared = (task.collaboration?.candidates ?? []).map(
      (c) => c.candidate_id,
    );
    const selected = (
      arbSelectedByTask[task.task_id] ??
      declared[0] ??
      ""
    ).trim();
    const rationale = (arbRationaleByTask[task.task_id] ?? "").trim();
    if (!selected || !rationale) {
      setTaskErrorById((prev) => ({
        ...prev,
        [task.task_id]: "Selected candidate and rationale are required.",
      }));
      return;
    }
    const opKey = `arb:${task.task_id}`;
    if (inFlightRef.current.has(opKey)) return;
    inFlightRef.current.add(opKey);
    setBusyId(opKey);
    try {
      const res = await onDispatch(
        buildCollaborationArbitrateCommand({
          roomId,
          taskId: task.task_id,
          expectedVersion: task.version,
          selectedCandidate: selected,
          citedCandidates: declared,
          missingEvidence: parseList(arbMissingByTask[task.task_id] ?? ""),
          rationale,
        }),
      );
      if (isRoomV2WriteOk(res)) {
        setArbRationaleByTask((prev) => {
          const next = { ...prev };
          delete next[task.task_id];
          return next;
        });
      } else {
        setTaskErrorById((prev) => ({
          ...prev,
          [task.task_id]: formatRoomV2Error(
            res?.result,
            lastError ?? "Arbitration failed.",
          ),
        }));
      }
    } finally {
      inFlightRef.current.delete(opKey);
      setBusyId(null);
    }
  }

  async function handleLoadSchedule(task: TaskView) {
    if (!onRequestSchedule) return;
    const opKey = `sched:${task.task_id}`;
    if (inFlightRef.current.has(opKey)) return;
    inFlightRef.current.add(opKey);
    setBusyId(opKey);
    try {
      const rec = await onRequestSchedule(task.task_id);
      if (rec) {
        setScheduleByTask((prev) => ({ ...prev, [task.task_id]: rec }));
      }
    } finally {
      inFlightRef.current.delete(opKey);
      setBusyId(null);
    }
  }

  async function handleReassign(task: TaskView, nextAssignee: string) {
    const opKey = `reassign:${task.task_id}`;
    if (inFlightRef.current.has(opKey)) return;
    inFlightRef.current.add(opKey);
    setBusyId(opKey);
    try {
      const res = await onDispatch(
        buildTaskReassignCommand({
          roomId,
          taskId: task.task_id,
          expectedVersion: task.version,
          assignee: nextAssignee,
          reason: "Lead-confirmed cross-node reassignment",
        }),
      );
      if (isRoomV2WriteOk(res)) {
        setScheduleByTask((prev) => {
          const next = { ...prev };
          delete next[task.task_id];
          return next;
        });
      } else {
        setTaskErrorById((prev) => ({
          ...prev,
          [task.task_id]: formatRoomV2Error(
            res?.result,
            lastError ?? "Reassign failed.",
          ),
        }));
      }
    } finally {
      inFlightRef.current.delete(opKey);
      setBusyId(null);
    }
  }

  return (
    <div className="flex flex-col gap-2.5 p-3">
      <datalist id="room-v2-assignees">
        {assignees.map((a) => (
          <option key={a} value={a} />
        ))}
      </datalist>
      <datalist id="room-v2-verifiers">
        {verifierSuggestions.map((v) => (
          <option key={v} value={v} />
        ))}
      </datalist>

      <div className="flex flex-wrap items-center justify-between gap-2">
        <span className="text-[11px] font-medium uppercase tracking-wide text-muted-foreground">
          Explicit Tasks ({tasks.length})
        </span>
        {canCreate && (
          <button
            type="button"
            onClick={() => {
              setCreating((v) => !v);
              setCreateError(null);
            }}
            className="rounded border border-border bg-secondary px-2 py-0.5 text-[11px] font-medium hover:bg-secondary/80"
          >
            {creating ? "Cancel" : "+ New Task"}
          </button>
        )}
      </div>

      {tasks.length > 0 && (
        <fieldset
          aria-label="Task status filter"
          className="m-0 flex flex-wrap items-center gap-1 border-0 p-0"
        >
          {(
            [
              { id: "active", label: "Active", count: activeCount },
              { id: "all", label: "All", count: tasks.length },
              { id: "done", label: "Done", count: doneCount },
            ] as const
          ).map((item) => (
            <button
              key={item.id}
              type="button"
              aria-pressed={activeFilter === item.id}
              onClick={() => setFilterOverride(item.id)}
              className={cn(
                "inline-flex items-center gap-1 rounded border px-2 py-0.5 text-[10.5px] font-medium transition-colors",
                activeFilter === item.id
                  ? "border-primary/40 bg-primary/15 text-primary"
                  : "border-border/60 text-muted-foreground hover:bg-foreground/5 hover:text-foreground",
              )}
            >
              <span>{item.label}</span>
              <span className="font-mono text-[10px] opacity-80">
                {item.count}
              </span>
            </button>
          ))}
        </fieldset>
      )}

      {creating && (
        <div className="flex flex-col gap-2 rounded-md border border-border bg-card p-2.5 text-xs">
          {sourceMessage && (
            <div className="flex items-center justify-between gap-2 rounded border border-primary/30 bg-primary/10 px-2 py-1 text-[11px] text-primary">
              <span className="font-mono">
                Source chat #{sourceMessage.seq}
              </span>
              <button
                type="button"
                onClick={() => {
                  setSourceMessage(null);
                  onClearDraftSource?.();
                }}
                className="text-[10px] underline hover:opacity-80"
              >
                Clear link
              </button>
            </div>
          )}
          {existingTasksForSource.length > 0 && (
            <div
              role="status"
              className="rounded border border-amber-500/40 bg-amber-500/10 px-2 py-1 text-[11px] text-amber-300"
            >
              Message #{sourceMessage?.seq} already linked to{" "}
              {existingTasksForSource.map((t) => t.task_id).join(", ")}. Confirm
              to avoid duplicate dispatch.
            </div>
          )}
          <div className="flex flex-col gap-1">
            <label
              htmlFor="task-goal"
              className="text-[10px] font-medium uppercase tracking-wide text-muted-foreground"
            >
              Goal *
            </label>
            <input
              id="task-goal"
              aria-label="Task goal"
              value={goal}
              onChange={(e) => setGoal(e.target.value)}
              placeholder="Business goal (1 sentence)"
              className="rounded border border-border bg-background px-2 py-1 text-xs outline-none focus:border-primary"
            />
          </div>
          <div className="flex flex-col gap-1">
            <label
              htmlFor="task-assignee"
              className="text-[10px] font-medium uppercase tracking-wide text-muted-foreground"
            >
              Assignee *
            </label>
            <input
              id="task-assignee"
              aria-label="Task assignee"
              value={assignee}
              onChange={(e) => {
                setAssigneeTouched(true);
                setAssigneeInput(e.target.value);
              }}
              placeholder="Assignee (e.g. admin/agy-pilot or oraclevm/agy)"
              list="room-v2-assignees"
              className="rounded border border-border bg-background px-2 py-1 text-xs outline-none focus:border-primary"
            />
          </div>
          <div className="flex flex-col gap-1">
            <label
              htmlFor="task-verifier"
              className="text-[10px] font-medium uppercase tracking-wide text-muted-foreground"
            >
              Verifier
            </label>
            <input
              id="task-verifier"
              aria-label="Task verifier"
              value={verifier}
              onChange={(e) => setVerifier(e.target.value)}
              placeholder="Independent verifier (optional, must differ from assignee)"
              list="room-v2-verifiers"
              className="rounded border border-border bg-background px-2 py-1 text-xs outline-none focus:border-primary"
            />
          </div>
          <div className="flex flex-col gap-1">
            <label
              htmlFor="task-scope"
              className="text-[10px] font-medium uppercase tracking-wide text-muted-foreground"
            >
              Scope * (comma-separated paths)
            </label>
            <input
              id="task-scope"
              aria-label="Task scope"
              required
              aria-invalid={missingScope}
              value={scope}
              onChange={(e) => setScope(e.target.value)}
              placeholder="Allowed scope (comma-separated paths)"
              className="rounded border border-border bg-background px-2 py-1 text-xs outline-none focus:border-primary"
            />
          </div>
          <div className="flex flex-col gap-1">
            <label
              htmlFor="task-acceptance"
              className="text-[10px] font-medium uppercase tracking-wide text-muted-foreground"
            >
              Acceptance Criteria * (comma-separated)
            </label>
            <input
              id="task-acceptance"
              aria-label="Task acceptance"
              required
              aria-invalid={missingAcceptance}
              value={acceptance}
              onChange={(e) => setAcceptance(e.target.value)}
              placeholder="Acceptance criteria (comma-separated)"
              className="rounded border border-border bg-background px-2 py-1 text-xs outline-none focus:border-primary"
            />
          </div>
          <div className="flex flex-col gap-1">
            <label
              htmlFor="task-collab-mode"
              className="text-[10px] font-medium uppercase tracking-wide text-muted-foreground"
            >
              Collaboration Mode
            </label>
            <select
              id="task-collab-mode"
              aria-label="Collaboration mode"
              value={collabMode}
              onChange={(e) => {
                setCollabMode(e.target.value as CollaborationMode);
                setCollabDetail("");
              }}
              className="w-full rounded border border-border bg-background px-2 py-1 text-xs outline-none focus:border-primary"
            >
              <option value="solo">Mode: solo</option>
              <option value="blind_review">Mode: blind_review</option>
              <option value="sharded">Mode: sharded</option>
              <option value="unified_arbiter">Mode: unified_arbiter</option>
            </select>
          </div>
          {collabMode !== "solo" && (
            <div className="flex flex-col gap-1">
              <label
                htmlFor="task-collab-detail"
                className="text-[10px] font-medium uppercase tracking-wide text-muted-foreground"
              >
                {collabMode === "blind_review"
                  ? "Reviewers *"
                  : collabMode === "sharded"
                    ? "Shard IDs *"
                    : "Arbiter Principal *"}
              </label>
              <input
                id="task-collab-detail"
                aria-label="Collaboration detail"
                value={collabDetail}
                onChange={(e) => setCollabDetail(e.target.value)}
                placeholder={
                  collabMode === "blind_review"
                    ? "Reviewers (comma-separated)"
                    : collabMode === "sharded"
                      ? "Shard IDs (comma-separated, e.g. rust, web)"
                      : "Arbiter principal ID (human)"
                }
                className="rounded border border-border bg-background px-2 py-1 text-xs outline-none focus:border-primary"
              />
            </div>
          )}
          {sameExecutorAndVerifier && (
            <div
              role="alert"
              className="rounded border border-rose-500/40 bg-rose-500/10 px-2 py-1 text-[11px] text-rose-300"
            >
              Verifier must be different from assignee.
            </div>
          )}
          {(missingScope || missingAcceptance) && (
            <p role="status" className="text-muted-foreground">
              {missingScope && "Enter at least one scope path. "}
              {missingAcceptance && "Enter at least one acceptance criterion."}
            </p>
          )}
          {createError && (
            <div
              role="alert"
              className="rounded border border-rose-500/40 bg-rose-500/10 px-2 py-1 text-[11px] text-rose-300"
            >
              {createError}
            </div>
          )}
          <div className="flex justify-end">
            <button
              type="button"
              disabled={
                !goal.trim() ||
                !assignee.trim() ||
                missingScope ||
                missingAcceptance ||
                sameExecutorAndVerifier ||
                busyId === "create"
              }
              onClick={handleCreate}
              className="rounded bg-primary px-2.5 py-1 text-xs font-medium text-primary-foreground disabled:opacity-50"
            >
              Create &amp; Dispatch
            </button>
          </div>
        </div>
      )}

      {tasks.length === 0 && (
        <div className="rounded-md border border-dashed border-border p-4 text-center text-xs text-muted-foreground">
          No explicit tasks yet. Ordinary messages remain plain chat.
        </div>
      )}

      {tasks.length > 0 && visibleTasks.length === 0 && (
        <div className="rounded-md border border-dashed border-border p-4 text-center text-xs text-muted-foreground">
          No {activeFilter === "active" ? "active" : "completed"} tasks.
        </div>
      )}

      {visibleTasks.map((task) => {
        const isClosed = isClosedTask(task);
        const expanded = isTaskCardExpanded(
          task,
          expandedTaskIds,
          focusedTaskId,
        );
        const hasUnknown = task.deliveries.some((d) => d.state === "unknown");
        const isPaused = Boolean(task.paused);
        const isBlocked = task.blocked_by_decisions.length > 0;
        const hasWarning = hasUnknown || isPaused || isBlocked;

        if (!expanded) {
          return (
            <button
              key={task.task_id}
              type="button"
              aria-expanded={false}
              onClick={() => toggleTaskCard(task)}
              className={cn(
                "flex w-full flex-col gap-1 rounded-md border px-2.5 py-1.5 text-left text-xs transition-colors hover:bg-card",
                isClosed ? "bg-card/65" : "bg-card",
                focusedTaskId === task.task_id
                  ? "border-primary ring-1 ring-primary/40"
                  : hasUnknown
                    ? "border-rose-500/50"
                    : isPaused || isBlocked
                      ? "border-amber-500/40"
                      : "border-border/80",
              )}
            >
              <div className="flex w-full items-center gap-1.5">
                <ChevronIcon expanded={false} />
                <span className="shrink-0 font-mono text-[11px] font-semibold text-primary">
                  {task.task_id}
                </span>
                <span
                  title={task.goal}
                  className={cn(
                    "min-w-0 flex-1 truncate",
                    isClosed
                      ? "text-muted-foreground"
                      : "font-medium text-foreground",
                  )}
                >
                  {task.goal}
                </span>
                {hasWarning && (
                  <span
                    aria-hidden="true"
                    className={cn(
                      "h-1.5 w-1.5 shrink-0 rounded-full",
                      hasUnknown ? "bg-rose-400" : "bg-amber-400",
                    )}
                  />
                )}
                <span
                  className={cn(
                    "shrink-0 rounded-full border px-1.5 py-0.5 text-[10px] font-medium",
                    STAGE_STYLE[task.stage],
                  )}
                >
                  {task.stage}
                </span>
              </div>
              {hasWarning && (
                <div className="flex flex-wrap items-center gap-1 pl-4">
                  {isPaused && (
                    <span
                      title={
                        task.pause_reason
                          ? `Paused: ${task.pause_reason}`
                          : "Paused by context change"
                      }
                      className="rounded-full border border-amber-500/40 bg-amber-500/15 px-1.5 py-0 text-[9.5px] font-medium text-amber-300"
                    >
                      paused
                    </span>
                  )}
                  {isBlocked && (
                    <span
                      title={`Blocked by decisions: ${task.blocked_by_decisions.join(", ")}`}
                      className="rounded-full border border-amber-500/40 bg-amber-500/15 px-1.5 py-0 text-[9.5px] font-medium text-amber-300"
                    >
                      blocked ({task.blocked_by_decisions.length})
                    </span>
                  )}
                  {hasUnknown && (
                    <span
                      title="Delivery state unknown: reconcile required"
                      className="rounded-full border border-rose-500/40 bg-rose-500/15 px-1.5 py-0 text-[9.5px] font-medium text-rose-300"
                    >
                      unknown
                    </span>
                  )}
                </div>
              )}
            </button>
          );
        }

        const verifyPerm = canVerifyTask(principal, task);
        const setVerifierPerm = canSetVerifier(principal, task);
        const resumePerm = canResumeTask(principal, task);
        const revealPerm = canRevealBlindReview(principal, task);
        const arbitratePerm = canArbitrateTask(principal, task);
        const reassignPerm = canReassignTask(principal, task);
        const scheduleRec = scheduleByTask[task.task_id];
        const taskError = taskErrorById[task.task_id];
        const verifyBusy = busyId === `verify:${task.task_id}`;
        const setVerifierBusy = busyId === `verifier:${task.task_id}`;
        const evidenceValue = evidenceByTask[task.task_id] ?? "";
        const reasonValue = reasonByTask[task.task_id] ?? "";
        const verifierInput = verifierByTask[task.task_id] ?? "";
        const editingVerifier = Boolean(editingVerifierByTask[task.task_id]);
        const formattedChecks = task.submission
          ? task.submission.checks
              .map((entry) => formatCheckEntry(entry))
              .filter((s) => s.length > 0)
          : [];

        return (
          <div
            key={task.task_id}
            className={cn(
              "flex flex-col gap-1.5 rounded-md border bg-card p-2.5 text-xs",
              focusedTaskId === task.task_id
                ? "border-primary ring-1 ring-primary/40"
                : hasUnknown
                  ? "border-rose-500/50"
                  : "border-border",
            )}
          >
            <button
              type="button"
              aria-expanded={true}
              onClick={() => toggleTaskCard(task)}
              className="flex w-full items-start justify-between gap-2 text-left"
            >
              <div className="flex min-w-0 items-start gap-1.5">
                <span className="mt-0.5">
                  <ChevronIcon expanded={true} />
                </span>
                <div className="min-w-0">
                  <span className="font-mono text-[11px] font-semibold text-primary">
                    {task.task_id}
                  </span>
                  <span className="ml-1.5 font-medium text-foreground">
                    {task.goal}
                  </span>
                </div>
              </div>
              <span
                className={cn(
                  "shrink-0 rounded-full border px-1.5 py-0.5 text-[10px] font-medium",
                  STAGE_STYLE[task.stage],
                )}
              >
                {task.stage}
              </span>
            </button>

            <div className="flex flex-wrap gap-x-3 gap-y-0.5 text-[11px] text-muted-foreground">
              <span>assignee: {task.assignee}</span>
              <span>verifier: {task.verifier ?? "unassigned"}</span>
              {task.creator && <span>creator: {task.creator}</span>}
              <span className="font-mono">v{task.version}</span>
            </div>

            <TaskLifecycleBadges
              status={deriveTaskLifecycleStatus(task)}
              compact
            />

            {task.linked_messages.length > 0 && (
              <div className="flex flex-wrap items-center gap-1 text-[11px]">
                <span className="text-muted-foreground">Discussion:</span>
                {task.linked_messages.map((ref) => {
                  const key = sourceMessageKey(ref);
                  const visible = canViewMessage ? canViewMessage(ref) : false;
                  return visible && onJumpToMessage ? (
                    <button
                      key={key}
                      type="button"
                      onClick={() => onJumpToMessage(ref)}
                      title={`Jump to chat message #${ref.seq} (epoch ${ref.epoch})`}
                      className="rounded border border-primary/35 bg-primary/10 px-1.5 py-0.5 font-mono text-[10px] text-primary hover:bg-primary/20"
                    >
                      #{ref.seq}
                    </button>
                  ) : (
                    <span
                      key={key}
                      title={`Original message #${ref.seq} is not visible in current authorized view`}
                      className="rounded border border-border bg-muted/40 px-1.5 py-0.5 font-mono text-[10px] text-muted-foreground"
                    >
                      #{ref.seq} (unavailable)
                    </span>
                  );
                })}
              </div>
            )}

            {setVerifierPerm.allowed &&
              (!editingVerifier ? (
                <div className="flex items-center">
                  <button
                    type="button"
                    onClick={() =>
                      setEditingVerifierByTask((prev) => ({
                        ...prev,
                        [task.task_id]: true,
                      }))
                    }
                    className="rounded border border-border bg-secondary px-2 py-0.5 text-[10.5px] font-medium hover:bg-secondary/80"
                  >
                    {task.verifier ? "Change verifier" : "Assign verifier"}
                  </button>
                </div>
              ) : (
                <div className="flex flex-wrap items-center gap-1.5">
                  <input
                    aria-label={`Set verifier for ${task.task_id}`}
                    value={verifierInput}
                    onChange={(e) =>
                      setVerifierByTask((prev) => ({
                        ...prev,
                        [task.task_id]: e.target.value,
                      }))
                    }
                    placeholder={
                      task.verifier
                        ? `New verifier (current: ${task.verifier})`
                        : "Select or enter verifier"
                    }
                    list="room-v2-verifiers"
                    className="min-w-0 flex-1 rounded border border-border bg-background px-2 py-0.5 text-[11px] outline-none focus:border-primary"
                  />
                  <button
                    type="button"
                    disabled={setVerifierBusy || !verifierInput.trim()}
                    onClick={() => handleSetVerifier(task)}
                    className="shrink-0 rounded bg-primary px-2 py-0.5 text-[11px] font-medium text-primary-foreground hover:bg-primary/90 disabled:opacity-50"
                  >
                    Save
                  </button>
                  <button
                    type="button"
                    disabled={setVerifierBusy}
                    onClick={() => {
                      setEditingVerifierByTask((prev) => {
                        const next = { ...prev };
                        delete next[task.task_id];
                        return next;
                      });
                      setTaskErrorById((prev) => {
                        const next = { ...prev };
                        delete next[task.task_id];
                        return next;
                      });
                    }}
                    className="shrink-0 rounded border border-border bg-secondary px-2 py-0.5 text-[11px] text-muted-foreground hover:bg-secondary/80 hover:text-foreground disabled:opacity-50"
                  >
                    Cancel
                  </button>
                </div>
              ))}

            {task.blocked_by_decisions.length > 0 && (
              <div className="rounded border border-amber-500/30 bg-amber-500/10 px-2 py-1 text-[11px] text-amber-300">
                Waiting on decisions: {task.blocked_by_decisions.join(", ")}
              </div>
            )}

            {task.paused && (
              <div className="flex flex-col gap-1 rounded border border-amber-500/40 bg-amber-500/10 p-2 text-[11px] text-amber-200">
                <div className="flex items-center justify-between gap-2 font-medium">
                  <span>
                    Paused by Context Change:{" "}
                    {task.pause_reason ?? "Input updated"}
                  </span>
                  {resumePerm.allowed ? (
                    <button
                      type="button"
                      disabled={busyId === `resume:${task.task_id}`}
                      onClick={() => handleResume(task)}
                      className="rounded border border-amber-400/50 bg-amber-500/20 px-2 py-0.5 text-[10.5px] font-medium hover:bg-amber-500/30 disabled:opacity-50"
                    >
                      Resume
                    </button>
                  ) : (
                    <span className="text-[10px] opacity-85">
                      {resumePerm.reason}
                    </span>
                  )}
                </div>
                {task.context_diffs && task.context_diffs.length > 0 && (
                  <div className="font-mono text-[10px] text-amber-200/90">
                    Diff:{" "}
                    {task.context_diffs
                      .map(
                        (d) =>
                          `${d.path} (${d.from_rev ?? "base"} -> ${d.to_rev})`,
                      )
                      .join(", ")}
                  </div>
                )}
                {task.paused_via_dependencies &&
                  task.paused_via_dependencies.length > 0 && (
                    <div className="text-[10px] opacity-85">
                      Via dependencies:{" "}
                      {task.paused_via_dependencies.join(", ")}
                    </div>
                  )}
              </div>
            )}

            {task.collaboration && (
              <div className="flex flex-col gap-1 rounded border border-border/80 bg-muted/20 p-2 text-[11px]">
                <div className="flex items-center justify-between gap-2">
                  <span className="font-mono text-[10.5px] font-medium text-foreground">
                    Mode: {task.collaboration.mode}
                    {task.collaboration.worktree_id
                      ? ` (worktree: ${task.collaboration.worktree_id})`
                      : ""}
                    {task.collaboration.blind_group
                      ? ` (${task.collaboration.blind_group})`
                      : ""}
                  </span>
                  {task.collaboration.mode === "blind_review" && (
                    <span className="text-[10px] text-muted-foreground">
                      {task.collaboration.revealed
                        ? "Authors revealed"
                        : "Authors hidden"}
                    </span>
                  )}
                </div>

                {task.collaboration.mode === "blind_review" &&
                  revealPerm.allowed && (
                    <div className="flex justify-end">
                      <button
                        type="button"
                        disabled={busyId === `reveal:${task.task_id}`}
                        onClick={() => handleReveal(task)}
                        className="rounded border border-border bg-secondary px-2 py-0.5 text-[10.5px] font-medium hover:bg-secondary/80 disabled:opacity-50"
                      >
                        Reveal Authors
                      </button>
                    </div>
                  )}

                {task.collaboration.mode === "sharded" &&
                  task.collaboration.shards && (
                    <div className="flex flex-col gap-0.5 font-mono text-[10px]">
                      {task.collaboration.shards.map((sh) => {
                        const rep = task.shard_reports?.[sh.shard_id];
                        return (
                          <div
                            key={sh.shard_id}
                            className="flex flex-wrap items-center justify-between gap-1 rounded bg-background/60 px-1.5 py-0.5"
                          >
                            <span>
                              {sh.shard_id} ({sh.input_scope})
                            </span>
                            {rep ? (
                              <span
                                className={
                                  rep.exit_code === 0
                                    ? "text-emerald-400"
                                    : "text-rose-400"
                                }
                              >
                                exit={rep.exit_code} | {rep.summary}
                              </span>
                            ) : (
                              <span className="text-muted-foreground">
                                pending
                              </span>
                            )}
                          </div>
                        );
                      })}
                    </div>
                  )}

                {task.collaboration.mode === "unified_arbiter" && (
                  <div className="flex flex-col gap-1">
                    <div className="text-[10.5px] text-muted-foreground">
                      Arbiter: {task.collaboration.arbiter} | Candidates:{" "}
                      {(task.collaboration.candidates ?? [])
                        .map((c) => `${c.candidate_id}@${c.rev}`)
                        .join(", ")}
                    </div>
                    {task.arbitration && (
                      <div className="rounded border border-emerald-500/30 bg-emerald-500/10 px-2 py-1 text-[10.5px] text-emerald-300">
                        Ruled: {task.arbitration.selected_candidate} by{" "}
                        {task.arbitration.arbiter} ({task.arbitration.rationale}
                        )
                        {task.arbitration.missing_evidence.length > 0 && (
                          <div>
                            Missing evidence:{" "}
                            {task.arbitration.missing_evidence.join(", ")}
                          </div>
                        )}
                      </div>
                    )}
                    {!arbitratePerm.allowed ? (
                      <div className="text-[10px] text-muted-foreground">
                        Arbiter read-only: {arbitratePerm.reason}
                      </div>
                    ) : (
                      <div className="flex flex-col gap-1">
                        <select
                          aria-label={`Select candidate for ${task.task_id}`}
                          value={
                            arbSelectedByTask[task.task_id] ??
                            task.collaboration.candidates?.[0]?.candidate_id ??
                            ""
                          }
                          onChange={(e) =>
                            setArbSelectedByTask((prev) => ({
                              ...prev,
                              [task.task_id]: e.target.value,
                            }))
                          }
                          className="rounded border border-border bg-background px-2 py-0.5 text-[11px]"
                        >
                          {(task.collaboration.candidates ?? []).map((c) => (
                            <option key={c.candidate_id} value={c.candidate_id}>
                              {c.candidate_id} ({c.rev})
                            </option>
                          ))}
                          <option value="none">none (reject all)</option>
                        </select>
                        <input
                          aria-label={`Missing evidence for ${task.task_id}`}
                          value={arbMissingByTask[task.task_id] ?? ""}
                          onChange={(e) =>
                            setArbMissingByTask((prev) => ({
                              ...prev,
                              [task.task_id]: e.target.value,
                            }))
                          }
                          placeholder="Missing evidence notes (comma-separated, optional)"
                          className="rounded border border-border bg-background px-2 py-0.5 text-[11px]"
                        />
                        <input
                          aria-label={`Arbitration rationale for ${task.task_id}`}
                          value={arbRationaleByTask[task.task_id] ?? ""}
                          onChange={(e) =>
                            setArbRationaleByTask((prev) => ({
                              ...prev,
                              [task.task_id]: e.target.value,
                            }))
                          }
                          placeholder="Unified ruling rationale (required)"
                          className="rounded border border-border bg-background px-2 py-0.5 text-[11px]"
                        />
                        <button
                          type="button"
                          disabled={busyId === `arb:${task.task_id}`}
                          onClick={() => handleArbitrate(task)}
                          className="self-end rounded bg-primary px-2 py-0.5 text-[10.5px] font-medium text-primary-foreground disabled:opacity-50"
                        >
                          Record Ruling
                        </button>
                      </div>
                    )}
                  </div>
                )}
              </div>
            )}

            {onRequestSchedule && task.stage === "open" && (
              <div className="flex flex-col gap-1">
                <div className="flex items-center justify-between gap-2">
                  <button
                    type="button"
                    disabled={busyId === `sched:${task.task_id}`}
                    onClick={() => handleLoadSchedule(task)}
                    className="rounded border border-border bg-secondary px-2 py-0.5 text-[10.5px] font-medium hover:bg-secondary/80 disabled:opacity-50"
                  >
                    Cross-Node Schedule
                  </button>
                  {!reassignPerm.allowed && (
                    <span className="text-[10px] text-amber-300">
                      {reassignPerm.reason}
                    </span>
                  )}
                </div>
                {scheduleRec && (
                  <div className="flex flex-col gap-1 rounded border border-border/80 bg-background/70 p-2 text-[10.5px]">
                    {!scheduleRec.reassign_allowed ? (
                      <div className="text-amber-300">
                        Reassign locked: {scheduleRec.blocked_reason}
                      </div>
                    ) : scheduleRec.candidates.length === 0 ? (
                      <div className="text-muted-foreground">
                        No eligible cross-node candidates available.
                      </div>
                    ) : (
                      scheduleRec.candidates.map((cand) => (
                        <div
                          key={cand.principal_id}
                          className="flex items-center justify-between gap-2"
                        >
                          <span className="font-mono">
                            #{cand.rank} {cand.principal_id} ({cand.reason})
                          </span>
                          {reassignPerm.allowed && (
                            <button
                              type="button"
                              disabled={busyId === `reassign:${task.task_id}`}
                              onClick={() =>
                                handleReassign(task, cand.principal_id)
                              }
                              className="rounded border border-primary/40 bg-primary/15 px-1.5 py-0.5 text-[10px] font-medium text-primary hover:bg-primary/25 disabled:opacity-50"
                            >
                              Reassign
                            </button>
                          )}
                        </div>
                      ))
                    )}
                  </div>
                )}
              </div>
            )}

            {task.cancel_reason && (
              <div className="rounded border border-rose-500/30 bg-rose-500/10 px-2 py-1 text-[11px] text-rose-300">
                Cancelled: {task.cancel_reason}
              </div>
            )}

            {task.return_reason && (
              <div className="rounded border border-rose-500/30 bg-rose-500/10 px-2 py-1 text-[11px] text-rose-300">
                Returned: {task.return_reason}
              </div>
            )}

            {task.submission && (
              <div className="flex flex-col gap-1 rounded border border-purple-500/30 bg-purple-500/5 p-2 text-[11px]">
                <div className="flex items-center justify-between gap-2 font-medium text-purple-200">
                  <span>
                    Delivery Evidence ({task.submission.submitted_by})
                  </span>
                  {task.submission.commit && (
                    <span className="font-mono text-[10px] text-muted-foreground">
                      commit {task.submission.commit.slice(0, 10)}
                    </span>
                  )}
                </div>
                {task.submission.changes.length > 0 && (
                  <div className="text-muted-foreground">
                    Changes: {task.submission.changes.join(", ")}
                  </div>
                )}
                {formattedChecks.length > 0 && (
                  <div className="text-emerald-300/90">
                    Checks: {formattedChecks.join(", ")}
                  </div>
                )}
                {task.submission.artifacts.length > 0 && (
                  <div className="text-muted-foreground">
                    Artifacts: {task.submission.artifacts.join(", ")}
                  </div>
                )}
                {task.submission.gaps.length > 0 && (
                  <div className="text-amber-300">
                    Gaps: {task.submission.gaps.join(", ")}
                  </div>
                )}
              </div>
            )}

            {task.verification && (
              <div
                className={cn(
                  "rounded border px-2 py-1 text-[11px]",
                  task.verification.verdict === "accept"
                    ? "border-emerald-500/30 bg-emerald-500/10 text-emerald-300"
                    : "border-rose-500/30 bg-rose-500/10 text-rose-300",
                )}
              >
                <div>
                  {task.verification.verdict === "accept"
                    ? "Accepted"
                    : "Returned"}{" "}
                  by {task.verification.verified_by}
                  {task.verification.reason
                    ? ` (${task.verification.reason})`
                    : ""}
                </div>
                {task.verification.evidence.length > 0 && (
                  <div className="text-[10.5px] opacity-90">
                    Evidence: {task.verification.evidence.join(", ")}
                  </div>
                )}
              </div>
            )}

            {task.stage === "in_review" && (
              <div className="flex flex-col gap-1.5 rounded border border-border bg-background/70 p-2">
                <div className="text-[11px] font-medium text-foreground">
                  Independent Verification
                </div>
                {!verifyPerm.allowed ? (
                  <div className="rounded border border-border/80 bg-muted/30 px-2 py-1 text-[11px] text-muted-foreground">
                    Read-only: {verifyPerm.reason}
                  </div>
                ) : (
                  <>
                    <input
                      aria-label={`Verification evidence for ${task.task_id}`}
                      value={evidenceValue}
                      onChange={(e) =>
                        setEvidenceByTask((prev) => ({
                          ...prev,
                          [task.task_id]: e.target.value,
                        }))
                      }
                      placeholder="Verification evidence (comma-separated, required)"
                      className="rounded border border-border bg-background px-2 py-1 text-xs outline-none focus:border-primary"
                    />
                    <input
                      aria-label={`Return reason for ${task.task_id}`}
                      value={reasonValue}
                      onChange={(e) =>
                        setReasonByTask((prev) => ({
                          ...prev,
                          [task.task_id]: e.target.value,
                        }))
                      }
                      placeholder="Return reason (required when returning)"
                      className="rounded border border-border bg-background px-2 py-1 text-xs outline-none focus:border-primary"
                    />
                    <div className="flex flex-wrap gap-1.5">
                      <button
                        type="button"
                        disabled={
                          verifyBusy || parseList(evidenceValue).length === 0
                        }
                        onClick={() => handleVerify(task, "accept")}
                        className="rounded bg-emerald-600 px-2.5 py-1 text-[11px] font-medium text-white hover:bg-emerald-500 disabled:opacity-50"
                      >
                        Accept
                      </button>
                      <button
                        type="button"
                        disabled={
                          verifyBusy ||
                          parseList(evidenceValue).length === 0 ||
                          !reasonValue.trim()
                        }
                        onClick={() => handleVerify(task, "return")}
                        className="rounded border border-rose-500/40 bg-rose-500/15 px-2.5 py-1 text-[11px] font-medium text-rose-300 hover:bg-rose-500/25 disabled:opacity-50"
                      >
                        Return
                      </button>
                    </div>
                  </>
                )}
              </div>
            )}

            {taskError && (
              <div
                role="alert"
                className="rounded border border-rose-500/40 bg-rose-500/10 px-2 py-1 text-[11px] text-rose-300"
              >
                {taskError}
              </div>
            )}

            {task.deliveries.map((d) => {
              const resendAllowed = canManualResendDelivery(d);
              const shortDeliveryId = shortenDeliveryId(d.delivery_id);
              return (
                <div
                  key={d.delivery_id}
                  className="flex flex-col gap-1 rounded border border-border/70 bg-background/60 px-2 py-1.5"
                >
                  <div className="flex items-center justify-between gap-2 text-[11px]">
                    <span className="min-w-0 truncate font-mono">
                      <span>{d.recipient}</span>{" "}
                      <span
                        title={d.delivery_id}
                        className="text-muted-foreground"
                      >
                        ({shortDeliveryId} #{d.attempt})
                      </span>
                    </span>
                    <span
                      className={cn(
                        "shrink-0 font-mono",
                        DELIVERY_STYLE[d.state],
                      )}
                    >
                      {d.state}
                    </span>
                  </div>
                  <div className="flex flex-wrap gap-1">
                    {Array.from(new Set(d.events)).map((ev) => (
                      <span
                        key={`${d.delivery_id}-${ev}`}
                        className="rounded bg-secondary px-1.5 py-0.5 font-mono text-[10px] text-muted-foreground"
                      >
                        {ev}
                      </span>
                    ))}
                  </div>
                  {d.state === "unknown" && (
                    <div className="mt-1 flex flex-wrap items-center gap-1.5">
                      <button
                        type="button"
                        disabled={!resendAllowed}
                        className="rounded border border-border px-2 py-0.5 text-[11px] opacity-45"
                        title="Manual resend is locked until delivery.reconcile completes"
                      >
                        Resend Locked
                      </button>
                      <button
                        type="button"
                        disabled={busyId === d.delivery_id}
                        onClick={() => handleReconcile(task, d)}
                        className="rounded border border-rose-500/40 bg-rose-500/15 px-2 py-0.5 text-[11px] font-medium text-rose-300 hover:bg-rose-500/25 disabled:opacity-50"
                      >
                        Reconcile
                      </button>
                    </div>
                  )}
                </div>
              );
            })}
          </div>
        );
      })}
    </div>
  );
}
