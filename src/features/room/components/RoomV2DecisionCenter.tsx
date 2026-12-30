import {
  buildDecisionOpenCommand,
  buildDecisionResolveCommand,
  canApproveDecision,
  canOpenDecision,
  type DecisionCategory,
  type DecisionView,
  formatRoomV2Error,
  isRoomV2WriteOk,
  type PrincipalV2,
  type RoomV2Command,
  type RoomV2WriteResponse,
  type TaskView,
} from "@/features/room/lib/roomV2";
import { cn } from "@/lib/utils";
import { useMemo, useRef, useState } from "react";

type Props = {
  roomId: string;
  decisions: DecisionView[];
  tasks?: TaskView[];
  principal: PrincipalV2 | null;
  lastError?: string | null;
  onDispatch: (
    cmd: RoomV2Command,
  ) => Promise<RoomV2WriteResponse | null | undefined>;
};

const CATEGORIES: readonly DecisionCategory[] = [
  "scope",
  "prototype",
  "policy",
  "first_run",
  "final_acceptance",
];

function parseList(raw: string): string[] {
  return raw
    .split(/[\n,]/)
    .map((s) => s.trim())
    .filter(Boolean);
}

export function RoomV2DecisionCenter({
  roomId,
  decisions,
  tasks = [],
  principal,
  lastError,
  onDispatch,
}: Props) {
  const [creating, setCreating] = useState(false);
  const [targetTaskId, setTargetTaskId] = useState("");
  const [category, setCategory] = useState<DecisionCategory>("policy");
  const [subjectRef, setSubjectRef] = useState("");
  const [background, setBackground] = useState("");
  const [approveImpact, setApproveImpact] = useState("Proceed with proposal");
  const [rejectImpact, setRejectImpact] = useState("Block and revise");
  const [recommended, setRecommended] = useState<"approve" | "reject">(
    "approve",
  );
  const [rationale, setRationale] = useState("");
  const [evidence, setEvidence] = useState("");
  const [approvers, setApprovers] = useState(
    principal?.kind === "human" ? principal.principal_id : "",
  );
  const [noAction, setNoAction] = useState(
    "Task stays blocked until decision is resolved",
  );
  const [createError, setCreateError] = useState<string | null>(null);

  const [reasonById, setReasonById] = useState<Record<string, string>>({});
  const [errorById, setErrorById] = useState<Record<string, string>>({});
  const [busyId, setBusyId] = useState<string | null>(null);
  const inFlightRef = useRef<Set<string>>(new Set());

  const openableTasks = useMemo(
    () => tasks.filter((t) => canOpenDecision(principal, t).allowed),
    [tasks, principal],
  );
  const effectiveTaskId =
    openableTasks.find((t) => t.task_id === targetTaskId)?.task_id ??
    openableTasks[0]?.task_id ??
    "";
  const effectiveApprovers =
    approvers.trim() ||
    (principal?.kind === "human" ? principal.principal_id : "");

  async function handleCreate() {
    const task = openableTasks.find((t) => t.task_id === effectiveTaskId);
    if (!task) {
      setCreateError("Select an active (non-closed) task first.");
      return;
    }
    const trimmedBg = background.trim();
    const trimmedRat = rationale.trim();
    const trimmedNoAct = noAction.trim();
    const evList = parseList(evidence);
    const appList = parseList(effectiveApprovers);
    if (
      !trimmedBg ||
      !trimmedRat ||
      !trimmedNoAct ||
      evList.length === 0 ||
      appList.length === 0
    ) {
      setCreateError(
        "Background, rationale, evidence, approvers, and no-action impact are required.",
      );
      return;
    }
    if (inFlightRef.current.has("create")) return;
    inFlightRef.current.add("create");
    setBusyId("create");
    setCreateError(null);
    try {
      const decisionId = `DEC-${Date.now().toString(36).toUpperCase()}`;
      const res = await onDispatch(
        buildDecisionOpenCommand({
          roomId,
          taskId: task.task_id,
          expectedVersion: task.version,
          decisionId,
          category,
          subjectRef: subjectRef.trim() || task.task_id,
          background: trimmedBg,
          choices: [
            {
              choice_id: "approve",
              label: "Approve",
              impact: approveImpact.trim() || "Proceed with proposal",
            },
            {
              choice_id: "reject",
              label: "Reject",
              impact: rejectImpact.trim() || "Block and revise",
            },
          ],
          recommended,
          rationale: trimmedRat,
          evidence: evList,
          approvers: appList,
          noAction: trimmedNoAct,
        }),
      );
      if (isRoomV2WriteOk(res)) {
        setSubjectRef("");
        setBackground("");
        setRationale("");
        setEvidence("");
        setCreateError(null);
        setCreating(false);
      } else {
        setCreateError(
          formatRoomV2Error(
            res?.result,
            lastError ?? "Failed to open decision. Inputs preserved.",
          ),
        );
      }
    } catch (e) {
      setCreateError(
        e instanceof Error ? e.message : "Failed to open decision.",
      );
    } finally {
      inFlightRef.current.delete("create");
      setBusyId(null);
    }
  }

  async function handleResolve(decision: DecisionView, choiceId: string) {
    if (inFlightRef.current.has(decision.decision_id)) return;
    inFlightRef.current.add(decision.decision_id);
    setBusyId(decision.decision_id);
    setErrorById((prev) => {
      const next = { ...prev };
      delete next[decision.decision_id];
      return next;
    });
    try {
      const res = await onDispatch(
        buildDecisionResolveCommand({
          roomId,
          taskId: decision.task_id,
          decisionId: decision.decision_id,
          choiceId,
          expectedRevision: decision.revision,
          reason:
            (reasonById[decision.decision_id] ?? "").trim() ||
            `Selected ${choiceId}`,
        }),
      );
      if (isRoomV2WriteOk(res)) {
        setReasonById((prev) => {
          const next = { ...prev };
          delete next[decision.decision_id];
          return next;
        });
      } else {
        setErrorById((prev) => ({
          ...prev,
          [decision.decision_id]: formatRoomV2Error(
            res?.result,
            lastError ?? "Decision failed.",
          ),
        }));
      }
    } catch (e) {
      setErrorById((prev) => ({
        ...prev,
        [decision.decision_id]:
          e instanceof Error ? e.message : "Decision failed.",
      }));
    } finally {
      inFlightRef.current.delete(decision.decision_id);
      setBusyId(null);
    }
  }

  return (
    <div className="flex flex-col gap-2.5 p-3">
      <div className="flex items-center justify-between gap-2">
        <span className="text-[11px] font-medium uppercase tracking-wide text-muted-foreground">
          Decisions ({decisions.length})
        </span>
        {openableTasks.length > 0 && (
          <button
            type="button"
            onClick={() => {
              setCreating((v) => !v);
              setCreateError(null);
            }}
            className="rounded border border-border bg-secondary px-2 py-0.5 text-[11px] font-medium hover:bg-secondary/80"
          >
            {creating ? "Cancel" : "+ New Decision"}
          </button>
        )}
      </div>

      {creating && openableTasks.length > 0 && (
        <div className="flex flex-col gap-2 rounded-md border border-border bg-card p-2.5 text-xs">
          <div className="flex flex-col gap-1">
            <label
              htmlFor="dec-task"
              className="text-[10px] font-medium uppercase tracking-wide text-muted-foreground"
            >
              Target Task *
            </label>
            <select
              id="dec-task"
              aria-label="Decision task"
              value={effectiveTaskId}
              onChange={(e) => setTargetTaskId(e.target.value)}
              className="w-full rounded border border-border bg-background px-2 py-1 text-xs outline-none focus:border-primary"
            >
              {openableTasks.map((t) => (
                <option key={t.task_id} value={t.task_id}>
                  {t.task_id} (v{t.version})
                </option>
              ))}
            </select>
          </div>
          <div className="flex flex-col gap-1">
            <label
              htmlFor="dec-category"
              className="text-[10px] font-medium uppercase tracking-wide text-muted-foreground"
            >
              Category
            </label>
            <select
              id="dec-category"
              aria-label="Decision category"
              value={category}
              onChange={(e) => setCategory(e.target.value as DecisionCategory)}
              className="w-full rounded border border-border bg-background px-2 py-1 text-xs outline-none focus:border-primary"
            >
              {CATEGORIES.map((c) => (
                <option key={c} value={c}>
                  {c}
                </option>
              ))}
            </select>
          </div>
          <div className="flex flex-col gap-1">
            <label
              htmlFor="dec-subject"
              className="text-[10px] font-medium uppercase tracking-wide text-muted-foreground"
            >
              Subject Ref
            </label>
            <input
              id="dec-subject"
              aria-label="Decision subject"
              value={subjectRef}
              onChange={(e) => setSubjectRef(e.target.value)}
              placeholder={`Default: ${effectiveTaskId}`}
              className="rounded border border-border bg-background px-2 py-1 text-xs outline-none focus:border-primary"
            />
          </div>
          <div className="flex flex-col gap-1">
            <label
              htmlFor="dec-bg"
              className="text-[10px] font-medium uppercase tracking-wide text-muted-foreground"
            >
              Background *
            </label>
            <input
              id="dec-bg"
              aria-label="Decision background"
              value={background}
              onChange={(e) => setBackground(e.target.value)}
              placeholder="What decision is needed"
              className="rounded border border-border bg-background px-2 py-1 text-xs outline-none focus:border-primary"
            />
          </div>
          <div className="flex flex-col gap-1">
            <label
              htmlFor="dec-approve-impact"
              className="text-[10px] font-medium uppercase tracking-wide text-muted-foreground"
            >
              Approve Impact
            </label>
            <input
              id="dec-approve-impact"
              aria-label="Approve impact"
              value={approveImpact}
              onChange={(e) => setApproveImpact(e.target.value)}
              placeholder="Impact if approved"
              className="rounded border border-border bg-background px-2 py-1 text-xs outline-none focus:border-primary"
            />
          </div>
          <div className="flex flex-col gap-1">
            <label
              htmlFor="dec-reject-impact"
              className="text-[10px] font-medium uppercase tracking-wide text-muted-foreground"
            >
              Reject Impact
            </label>
            <input
              id="dec-reject-impact"
              aria-label="Reject impact"
              value={rejectImpact}
              onChange={(e) => setRejectImpact(e.target.value)}
              placeholder="Impact if rejected"
              className="rounded border border-border bg-background px-2 py-1 text-xs outline-none focus:border-primary"
            />
          </div>
          <div className="flex flex-col gap-1">
            <label
              htmlFor="dec-rec"
              className="text-[10px] font-medium uppercase tracking-wide text-muted-foreground"
            >
              Recommendation
            </label>
            <select
              id="dec-rec"
              aria-label="Recommended choice"
              value={recommended}
              onChange={(e) =>
                setRecommended(e.target.value as "approve" | "reject")
              }
              className="w-full rounded border border-border bg-background px-2 py-1 text-xs outline-none focus:border-primary"
            >
              <option value="approve">Recommend: approve</option>
              <option value="reject">Recommend: reject</option>
            </select>
          </div>
          <div className="flex flex-col gap-1">
            <label
              htmlFor="dec-rationale"
              className="text-[10px] font-medium uppercase tracking-wide text-muted-foreground"
            >
              Rationale *
            </label>
            <input
              id="dec-rationale"
              aria-label="Decision rationale"
              value={rationale}
              onChange={(e) => setRationale(e.target.value)}
              placeholder="Why the recommended option is preferred"
              className="rounded border border-border bg-background px-2 py-1 text-xs outline-none focus:border-primary"
            />
          </div>
          <div className="flex flex-col gap-1">
            <label
              htmlFor="dec-evidence"
              className="text-[10px] font-medium uppercase tracking-wide text-muted-foreground"
            >
              Evidence * (comma-separated)
            </label>
            <input
              id="dec-evidence"
              aria-label="Decision evidence"
              value={evidence}
              onChange={(e) => setEvidence(e.target.value)}
              placeholder="e.g. docs/spec.md, #583"
              className="rounded border border-border bg-background px-2 py-1 text-xs outline-none focus:border-primary"
            />
          </div>
          <div className="flex flex-col gap-1">
            <label
              htmlFor="dec-approvers"
              className="text-[10px] font-medium uppercase tracking-wide text-muted-foreground"
            >
              Approvers * (human, comma-separated)
            </label>
            <input
              id="dec-approvers"
              aria-label="Decision approvers"
              value={effectiveApprovers}
              onChange={(e) => setApprovers(e.target.value)}
              placeholder="e.g. admin"
              className="rounded border border-border bg-background px-2 py-1 text-xs outline-none focus:border-primary"
            />
          </div>
          <div className="flex flex-col gap-1">
            <label
              htmlFor="dec-no-action"
              className="text-[10px] font-medium uppercase tracking-wide text-muted-foreground"
            >
              No-Action Impact *
            </label>
            <input
              id="dec-no-action"
              aria-label="No action impact"
              value={noAction}
              onChange={(e) => setNoAction(e.target.value)}
              placeholder="Impact if no decision is made"
              className="rounded border border-border bg-background px-2 py-1 text-xs outline-none focus:border-primary"
            />
          </div>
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
              disabled={busyId === "create"}
              onClick={handleCreate}
              className="rounded bg-primary px-2.5 py-1 text-xs font-medium text-primary-foreground disabled:opacity-50"
            >
              Open Decision
            </button>
          </div>
        </div>
      )}

      {decisions.length === 0 && (
        <div className="rounded-md border border-dashed border-border p-4 text-center text-xs text-muted-foreground">
          No pending or recorded decisions.
          {openableTasks.length === 0 && (
            <div className="mt-1 text-[11px] opacity-80">
              Create or select an active task to open a decision card.
            </div>
          )}
        </div>
      )}

      {decisions.map((d) => {
        const perm = canApproveDecision(principal, d);
        const decisionError = errorById[d.decision_id];
        return (
          <div
            key={d.decision_id}
            className={cn(
              "flex flex-col gap-1.5 rounded-md border bg-card p-2.5 text-xs",
              d.status === "pending" ? "border-primary/40" : "border-border",
            )}
          >
            <div className="flex items-start justify-between gap-2">
              <div className="min-w-0">
                <span className="font-mono text-[11px] font-semibold text-purple-300">
                  {d.decision_id}
                </span>
                <span className="ml-1.5 font-medium">
                  {d.subject_ref} (rev {d.revision})
                </span>
              </div>
              <div className="flex shrink-0 gap-1">
                <span className="rounded-full border border-purple-500/30 bg-purple-500/15 px-1.5 py-0.5 text-[10px] text-purple-300">
                  {d.category}
                </span>
                <span
                  className={cn(
                    "rounded-full border px-1.5 py-0.5 text-[10px]",
                    d.status === "pending"
                      ? "border-amber-500/30 bg-amber-500/15 text-amber-300"
                      : "border-emerald-500/30 bg-emerald-500/15 text-emerald-300",
                  )}
                >
                  {d.status}
                </span>
              </div>
            </div>

            <p className="text-[11.5px] text-foreground">{d.background}</p>
            <div className="text-[11px] text-muted-foreground">
              Recommended:{" "}
              <span className="text-foreground">{d.recommended}</span>
              {d.rationale ? ` (${d.rationale})` : ""}
            </div>
            <div className="text-[11px] text-muted-foreground">
              Blocks: {d.blocks.length > 0 ? d.blocks.join(", ") : "none"} | No
              action: {d.no_action}
            </div>
            {d.evidence.length > 0 && (
              <div className="text-[11px] text-muted-foreground">
                Evidence: {d.evidence.join(", ")}
              </div>
            )}
            {d.deadline && (
              <div className="text-[11px] text-amber-300/90">
                Deadline: {d.deadline} (remind only, never auto-approves)
              </div>
            )}

            {d.stale_approval_invalidated && (
              <div className="rounded border border-amber-500/40 bg-amber-500/10 px-2 py-1 text-[11px] text-amber-300">
                Prior approval invalidated by new revision {d.revision}.
                Re-review required.
              </div>
            )}

            {d.status === "resolved" ? (
              <div className="rounded border border-emerald-500/30 bg-emerald-500/10 px-2 py-1 text-[11px] text-emerald-300">
                Resolved: {d.resolved_choice} by {d.resolved_by}
                {d.resolved_reason ? ` (${d.resolved_reason})` : ""}
              </div>
            ) : !perm.allowed ? (
              <div className="rounded border border-rose-500/30 bg-rose-500/10 px-2 py-1 text-[11px] text-rose-300">
                Read-only: {perm.reason}
              </div>
            ) : (
              <div className="mt-1 flex flex-col gap-1.5">
                <input
                  aria-label={`Decision rationale for ${d.decision_id}`}
                  value={reasonById[d.decision_id] ?? ""}
                  onChange={(e) =>
                    setReasonById((prev) => ({
                      ...prev,
                      [d.decision_id]: e.target.value,
                    }))
                  }
                  placeholder="Decision rationale (optional)"
                  className="rounded border border-border bg-background px-2 py-1 text-xs outline-none focus:border-primary"
                />
                <div className="flex flex-wrap gap-1.5">
                  {d.choices.map((ch) => (
                    <button
                      key={ch.choice_id}
                      type="button"
                      disabled={busyId === d.decision_id}
                      onClick={() => handleResolve(d, ch.choice_id)}
                      title={ch.impact}
                      className={cn(
                        "rounded px-2.5 py-1 text-xs font-medium disabled:opacity-50",
                        ch.choice_id === "reject"
                          ? "border border-rose-500/40 bg-rose-500/15 text-rose-300 hover:bg-rose-500/25"
                          : "bg-primary text-primary-foreground hover:bg-primary/90",
                      )}
                    >
                      {ch.label}
                    </button>
                  ))}
                </div>
              </div>
            )}

            {decisionError && (
              <div
                role="alert"
                className="rounded border border-rose-500/40 bg-rose-500/10 px-2 py-1 text-[11px] text-rose-300"
              >
                {decisionError}
              </div>
            )}
          </div>
        );
      })}
    </div>
  );
}
