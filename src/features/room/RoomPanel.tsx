import {
  Conversation,
  ConversationContent,
  ConversationEmptyState,
  ConversationScrollButton,
} from "@/components/ai-elements/conversation";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { HubConnectForm } from "@/features/room/components/HubConnectForm";
import { RoomDispatchPolicyPanel } from "@/features/room/components/RoomDispatchPolicyPanel";
import { RoomV2DecisionCenter } from "@/features/room/components/RoomV2DecisionCenter";
import {
  type DraftSourceMessage,
  RoomV2TaskList,
  taskDraftFromMessage,
} from "@/features/room/components/RoomV2TaskList";
import {
  type Attachment,
  composePost,
  formatParticipantLabel,
  MAX_ATTACHMENT_BYTES,
  MAX_ATTACHMENTS,
  peek,
  type RoomMsg,
  type RoomRef,
  type RosterEntry,
} from "@/features/room/lib/room";
import {
  buildTaskLinkMessageCommand,
  canLinkMessageToTask,
  findTasksForMessage,
  formatRoomV2Error,
  formatTelemetryBadge,
  isRoomV2WriteOk,
  type SourceMessageRef,
  type TaskView,
} from "@/features/room/lib/roomV2";
import { useRoomStore } from "@/features/room/store/roomStore";
import { useRoomV2Store } from "@/features/room/store/roomV2Store";
import { openSettingsWindow } from "@/features/settings/openSettingsWindow";
import { currentWorkspaceEnv } from "@/features/workspace";
import { cn } from "@/lib/utils";
import { invoke, isTauri } from "@tauri-apps/api/core";
import { useEffect, useMemo, useRef, useState } from "react";

type Props = {
  /** Workspace root: locates `.phantom/agents.yaml` and `.phantom/handoff/`. */
  cwd: string | undefined;
  /** Standalone `/room` page (e.g. `room-only` browser session without workspace chrome). */
  standalone?: boolean;
};

type DirEntry = { name: string; kind: "file" | "dir" | "symlink" };

const ROSTER_POLL_MS = 15_000;
const ROSTER_FAST_MS = 3_000;
const FAST_FOR_MS = 90_000;
const PEEK_EVERY_MS = 3_000;

type Pending = Attachment & { key: number };
let nextPendingKey = 1;

/**
 * The room, as a chat plus Room v2 tasks and decisions.
 */
export function RoomPanel({ cwd, standalone = false }: Props) {
  const messages = useRoomStore((s) => s.messages);
  const roster = useRoomStore((s) => s.roster);
  const localPeer = useRoomStore((s) => s.localPeer);
  const currentUser = useRoomStore((s) => s.currentUser);
  const currentRole = useRoomStore((s) => s.currentRole);
  const room = useRoomStore((s) => s.room);
  const epoch = useRoomStore((s) => s.epoch);
  const hasOlder = useRoomStore((s) => s.hasOlder);
  const loadingOlder = useRoomStore((s) => s.loadingOlder);
  const gap = useRoomStore((s) => s.gap);
  const unavailable = useRoomStore((s) => s.unavailable);
  const hub = useRoomStore((s) => s.hub);
  const subscribe = useRoomStore((s) => s.subscribe);
  const disconnect = useRoomStore((s) => s.disconnect);
  const refreshRoster = useRoomStore((s) => s.refreshRoster);
  const loadOlder = useRoomStore((s) => s.loadOlder);
  const clearHistory = useRoomStore((s) => s.clearHistory);
  const send = useRoomStore((s) => s.send);

  const v2Supported = useRoomV2Store((s) => s.supported);
  const v2AuthMode = useRoomV2Store((s) => s.authMode);
  const v2Principal = useRoomV2Store((s) => s.principal);
  const v2Projection = useRoomV2Store((s) => s.projection);
  const v2Telemetry = useRoomV2Store((s) => s.telemetry);
  const v2LastError = useRoomV2Store((s) => s.lastError);
  const initV2 = useRoomV2Store((s) => s.init);
  const resetV2 = useRoomV2Store((s) => s.reset);
  const dispatchV2 = useRoomV2Store((s) => s.dispatch);
  const refreshTelemetryV2 = useRoomV2Store((s) => s.refreshTelemetry);
  const recommendScheduleV2 = useRoomV2Store((s) => s.recommendSchedule);

  const [activeTab, setActiveTab] = useState<
    "chat" | "tasks" | "decisions" | "policy"
  >("chat");
  const [draftSourceMessage, setDraftSourceMessage] =
    useState<DraftSourceMessage | null>(null);
  const [focusedTaskId, setFocusedTaskId] = useState<string | null>(null);
  const [highlightedSeq, setHighlightedSeq] = useState<number | null>(null);
  const [linkingSeq, setLinkingSeq] = useState<number | null>(null);
  const linkingSeqRef = useRef<Set<number>>(new Set());
  const [linkError, setLinkError] = useState<string | null>(null);
  const [connectDialogOpen, setConnectDialogOpen] = useState(false);
  const [switchingHub, setSwitchingHub] = useState(false);
  const [showOfflineRoster, setShowOfflineRoster] = useState(false);
  const [historyDialogOpen, setHistoryDialogOpen] = useState(false);
  const [pruneBeforeSeq, setPruneBeforeSeq] = useState("");
  const [confirmClearAll, setConfirmClearAll] = useState(false);
  const [pruning, setPruning] = useState(false);
  const [pruneStatus, setPruneStatus] = useState<string | null>(null);

  const [text, setText] = useState("");
  const [refs, setRefs] = useState<RoomRef[]>([]);
  const [handoffs, setHandoffs] = useState<string[]>([]);
  const [picking, setPicking] = useState(false);
  const [sending, setSending] = useState(false);
  const [sendError, setSendError] = useState<string | null>(null);
  const [attached, setAttached] = useState<Pending[]>([]);
  const inputRef = useRef<HTMLTextAreaElement>(null);
  const fileRef = useRef<HTMLInputElement>(null);
  const fastUntil = useRef(0);
  const [peeking, setPeeking] = useState<string | null>(null);
  const [screen, setScreen] = useState<{ text: string; error?: string } | null>(
    null,
  );

  useEffect(() => {
    if (!peeking) return;
    let open = true;
    setScreen(null);
    const load = async () => {
      try {
        const text = await peek(peeking);
        if (open) setScreen({ text });
      } catch (e) {
        if (open)
          setScreen({
            text: "",
            error: e instanceof Error ? e.message : String(e),
          });
      }
    };
    void load();
    const timer = setInterval(() => void load(), PEEK_EVERY_MS);
    return () => {
      open = false;
      clearInterval(timer);
    };
  }, [peeking]);

  useEffect(() => {
    void subscribe();
  }, [subscribe]);

  useEffect(() => {
    void initV2(room || "main");
  }, [initV2, room]);

  useEffect(() => {
    if (!v2Supported) return;
    void refreshTelemetryV2();
  }, [v2Supported, refreshTelemetryV2]);

  const rosterCwd = cwd ?? (hub || !isTauri() ? "" : undefined);
  useEffect(() => {
    if (rosterCwd === undefined) return;
    let last = 0;
    const tick = () => {
      const now = Date.now();
      if (now < fastUntil.current || now - last >= ROSTER_POLL_MS) {
        last = now;
        void refreshRoster(rosterCwd);
      }
    };
    tick();
    const timer = setInterval(tick, ROSTER_FAST_MS);
    return () => clearInterval(timer);
  }, [rosterCwd, refreshRoster]);

  const pendingDraft = useRef(0);
  useEffect(() => {
    if (!cwd || !epoch || !room || activeTab !== "chat") return;
    return () => {
      pendingDraft.current++;
    };
  }, [cwd, epoch, room, activeTab]);

  async function openTaskDraft(m: RoomMsg, ref: SourceMessageRef) {
    const request = ++pendingDraft.current;
    const target = m.mentions.length === 1 ? m.mentions[0] : undefined;
    const assignee = target?.agent
      ? `${target.peer}/${target.agent}`
      : undefined;
    let saved: unknown;
    if (
      cwd &&
      assignee &&
      /^[a-zA-Z0-9_-]+$/.test(ref.epoch) &&
      Number.isSafeInteger(ref.seq)
    ) {
      try {
        const file = await invoke<{ kind: string; content?: string }>(
          "fs_read_file",
          {
            path: `${cwd}/.phantom/handoff/task-${ref.epoch}-${ref.seq}.json`,
            workspace: currentWorkspaceEnv(),
          },
        );
        if (file.kind === "text" && file.content)
          saved = JSON.parse(file.content);
      } catch {
        // Chat messages without a local task draft still open the editable form.
      }
    }
    if (request !== pendingDraft.current) return;
    setDraftSourceMessage(
      taskDraftFromMessage(ref, m.text, assignee, room || "main", saved),
    );
    setActiveTab("tasks");
  }

  const openPicker = async () => {
    setPicking((p) => !p);
    if (picking || !cwd) return;
    try {
      const entries = await invoke<DirEntry[]>("fs_read_dir", {
        path: `${cwd}/.phantom/handoff`,
        workspace: currentWorkspaceEnv(),
      });
      setHandoffs(entries.filter((e) => e.kind === "file").map((e) => e.name));
    } catch {
      setHandoffs([]);
    }
  };

  const submit = async () => {
    const post = composePost(
      text,
      attached.map(({ name, text }) => ({ name, text })),
    );
    if (!post || sending) return;
    if (post.attach.length > MAX_ATTACHMENTS) {
      setSendError(`at most ${MAX_ATTACHMENTS} attachments per message`);
      return;
    }
    setSending(true);
    setSendError(null);
    try {
      await send(post.text, refs, post.attach);
      setText("");
      setRefs([]);
      setAttached([]);
      if (post.text.includes("@")) fastUntil.current = Date.now() + FAST_FOR_MS;
    } catch (e) {
      setSendError(e instanceof Error ? e.message : String(e));
    } finally {
      setSending(false);
    }
  };

  const attachFiles = async (files: File[]) => {
    setSendError(null);
    const next = [...attached];
    for (const file of files) {
      if (next.length >= MAX_ATTACHMENTS) {
        setSendError(`at most ${MAX_ATTACHMENTS} attachments per message`);
        break;
      }
      if (file.size > MAX_ATTACHMENT_BYTES) {
        setSendError(`${file.name} is over 64 KiB`);
        continue;
      }
      const content = await file.text();
      if (content.includes("\0")) {
        setSendError(`${file.name} is not a text file`);
        continue;
      }
      next.push({ name: file.name, text: content, key: nextPendingKey++ });
    }
    setAttached(next);
  };

  const mentionable = useMemo(
    () => roster.filter((r) => r.agent !== null && r.running),
    [roster],
  );

  const telemetryById = useMemo(
    () => new Map(v2Telemetry.map((t) => [t.principal_id, t])),
    [v2Telemetry],
  );

  const offlineAgents = useMemo(() => {
    const ids = new Map<string, { id: string; label: string; title: string }>();
    for (const r of roster) {
      if (r.agent !== null && !r.running) {
        const tel = telemetryById.get(r.id);
        ids.set(r.id, {
          id: r.id,
          label: `${r.peer}/${r.agent}`,
          title: [
            r.role,
            "offline",
            tel ? formatTelemetryBadge(tel).tooltip : null,
          ]
            .filter(Boolean)
            .join(" | "),
        });
      }
    }
    for (const t of v2Telemetry) {
      if (
        t.availability === "offline" &&
        !ids.has(t.principal_id) &&
        !mentionable.some((m) => m.id === t.principal_id)
      ) {
        ids.set(t.principal_id, {
          id: t.principal_id,
          label: t.principal_id,
          title: `offline | ${formatTelemetryBadge(t).tooltip}`,
        });
      }
    }
    return [...ids.values()].sort((a, b) => a.id.localeCompare(b.id));
  }, [roster, v2Telemetry, telemetryById, mentionable]);

  const duplicateAgentNames = useMemo(() => {
    const counts = new Map<string, number>();
    for (const r of mentionable) {
      if (r.agent) counts.set(r.agent, (counts.get(r.agent) ?? 0) + 1);
    }
    return new Set(
      [...counts.entries()].filter(([, n]) => n > 1).map(([name]) => name),
    );
  }, [mentionable]);

  const inState = (...states: string[]) =>
    roster
      .filter(
        (r) => r.agent !== null && r.running && states.includes(r.state ?? ""),
      )
      .map((r) => `${r.peer}/${r.agent}`);
  const busy = inState("working", "started");
  const waiting = inState("attention");

  const insertMention = (entry: RosterEntry) => {
    if (!entry.agent) return;
    const needsQualified =
      duplicateAgentNames.has(entry.agent) || entry.peer !== localPeer;
    const mention = needsQualified
      ? `${entry.peer}/${entry.agent}`
      : entry.agent;
    setText((t) => `${t}${t && !t.endsWith(" ") ? " " : ""}@${mention} `);
    inputRef.current?.focus();
  };

  const effectiveUser = v2Principal?.principal_id ?? currentUser;
  const isConnected = !unavailable && Boolean(room || hub || !isTauri());
  const isRoomOnly = standalone || currentRole === "room-only";
  const canManageHistory = !isTauri() && !hub && currentRole === "admin";
  const canManageDispatchPolicy = canManageHistory && v2AuthMode === "cookie";
  const dispatchPolicyUnauthorizedReason =
    isTauri() || hub
      ? "Same-origin Hub browser admin session is required to manage dispatch policy."
      : currentRole !== "admin"
        ? `Admin role required to manage dispatch policy (current role: ${currentRole ?? "unauthenticated"}).`
        : "Direct browser cookie session required to manage dispatch policy.";

  const runPrune = async (
    spec:
      | { mode: "notices_only" }
      | { mode: "keep_last"; keep: number }
      | { mode: "before_seq"; before_seq: number },
  ) => {
    if (pruning) return;
    setPruning(true);
    setPruneStatus(null);
    try {
      const res = await clearHistory(spec);
      setPruneStatus(
        res.removed > 0
          ? `Cleared ${res.removed} messages (${res.remaining} left${res.backupFile ? `, backup: ${res.backupFile}` : ""}).`
          : "No messages matched.",
      );
      setConfirmClearAll(false);
    } catch (e) {
      setPruneStatus(`Failed: ${e instanceof Error ? e.message : String(e)}`);
    } finally {
      setPruning(false);
    }
  };

  const handleSignOut = async () => {
    try {
      await fetch("/api/auth/logout", {
        method: "POST",
        credentials: "same-origin",
      });
    } catch {
      // Redirect to login even if the network request fails.
    }
    window.location.assign("/login");
  };

  return (
    <div className="flex h-full min-h-0 flex-col overflow-hidden text-sm">
      <div className="flex shrink-0 items-center gap-2 border-b border-border/60 px-3 py-2">
        <span className="font-medium">Room</span>
        {room && (
          <span className="truncate text-xs text-muted-foreground">
            #{room}
          </span>
        )}
        {hub && (
          <span className="truncate text-[11px] text-muted-foreground/70">
            @ {hub.replace(/^https?:\/\//, "")}
          </span>
        )}
        {gap && (
          <span className="text-[11px] text-muted-foreground">
            catching up...
          </span>
        )}
        <button
          type="button"
          onClick={() => {
            setSwitchingHub(!isConnected);
            setConnectDialogOpen(true);
          }}
          className={cn(
            "ml-auto inline-flex shrink-0 items-center gap-1.5 rounded-full border px-2 py-0.5 text-[11px] transition-colors",
            isConnected
              ? "border-emerald-500/40 bg-emerald-500/10 text-emerald-500"
              : "border-border/60 text-muted-foreground hover:text-foreground",
          )}
          title={
            isConnected
              ? `Connected${effectiveUser ? ` as ${effectiveUser}` : ""}`
              : "Connect to a Phantom Hub"
          }
        >
          <span
            className={cn(
              "h-1.5 w-1.5 rounded-full",
              isConnected ? "bg-emerald-500" : "bg-muted-foreground/50",
            )}
          />
          <span>{isConnected ? "Connected" : "Connect"}</span>
        </button>
        <button
          type="button"
          onClick={() => {
            if (rosterCwd !== undefined) void refreshRoster(rosterCwd);
            if (v2Supported) void refreshTelemetryV2();
          }}
          className="shrink-0 text-xs text-muted-foreground hover:text-foreground"
        >
          Refresh
        </button>
        {canManageHistory && (
          <button
            type="button"
            onClick={() => {
              setPruneStatus(null);
              setConfirmClearAll(false);
              setHistoryDialogOpen(true);
            }}
            className="shrink-0 text-xs text-muted-foreground hover:text-foreground"
            title="Prune or archive chat history (admin only)"
          >
            History
          </button>
        )}
        {standalone && (
          <button
            type="button"
            onClick={() => void handleSignOut()}
            className="shrink-0 text-xs text-muted-foreground hover:text-foreground"
          >
            Sign out
          </button>
        )}
      </div>

      <Dialog
        open={historyDialogOpen}
        onOpenChange={(open) => {
          setHistoryDialogOpen(open);
          if (!open) setConfirmClearAll(false);
        }}
      >
        <DialogContent className="max-w-sm">
          <DialogHeader>
            <DialogTitle className="text-sm">Manage Chat History</DialogTitle>
          </DialogHeader>
          <div className="flex flex-col gap-2.5 text-xs">
            <p className="text-[11px] text-muted-foreground">
              Prunes chat log only. Room v2 tasks and decisions are never
              affected. A timestamped backup is saved automatically on the Hub.
            </p>
            <div className="flex flex-col gap-1.5">
              <Button
                type="button"
                size="sm"
                variant="outline"
                disabled={pruning}
                className="justify-start text-xs"
                onClick={() => void runPrune({ mode: "notices_only" })}
              >
                Clear system notices only
              </Button>
              <Button
                type="button"
                size="sm"
                variant="outline"
                disabled={pruning}
                className="justify-start text-xs"
                onClick={() => void runPrune({ mode: "keep_last", keep: 100 })}
              >
                Keep latest 100 messages
              </Button>
              <div className="flex items-center gap-1.5">
                <input
                  aria-label="Clear messages before sequence number"
                  type="number"
                  min={1}
                  value={pruneBeforeSeq}
                  onChange={(e) => setPruneBeforeSeq(e.target.value)}
                  placeholder="Before #seq (e.g. 500)"
                  className="min-w-0 flex-1 rounded border border-border bg-background px-2 py-1 text-xs outline-none focus:border-primary"
                />
                <Button
                  type="button"
                  size="sm"
                  variant="outline"
                  disabled={pruning || !(Number(pruneBeforeSeq) > 0)}
                  className="shrink-0 text-xs"
                  onClick={() => {
                    const seq = Math.floor(Number(pruneBeforeSeq));
                    if (seq > 0) {
                      void runPrune({ mode: "before_seq", before_seq: seq });
                    }
                  }}
                >
                  Clear before
                </Button>
              </div>
              {!confirmClearAll ? (
                <Button
                  type="button"
                  size="sm"
                  variant="ghost"
                  disabled={pruning}
                  className="justify-start text-xs text-destructive hover:bg-destructive/10 hover:text-destructive"
                  onClick={() => setConfirmClearAll(true)}
                >
                  Clear all chat history...
                </Button>
              ) : (
                <div className="flex items-center justify-between gap-2 rounded border border-destructive/40 bg-destructive/10 px-2 py-1.5">
                  <span className="text-[11px] text-destructive">
                    Archive &amp; clear all messages?
                  </span>
                  <div className="flex gap-1">
                    <Button
                      type="button"
                      size="sm"
                      variant="ghost"
                      className="h-6 px-2 text-[11px]"
                      onClick={() => setConfirmClearAll(false)}
                    >
                      Cancel
                    </Button>
                    <Button
                      type="button"
                      size="sm"
                      variant="destructive"
                      disabled={pruning}
                      className="h-6 px-2 text-[11px]"
                      onClick={() =>
                        void runPrune({ mode: "keep_last", keep: 0 })
                      }
                    >
                      Confirm
                    </Button>
                  </div>
                </div>
              )}
            </div>
            {pruneStatus && (
              <p role="status" className="text-[11px] text-muted-foreground">
                {pruneStatus}
              </p>
            )}
          </div>
        </DialogContent>
      </Dialog>

      <Dialog
        open={connectDialogOpen}
        onOpenChange={(open) => {
          setConnectDialogOpen(open);
          if (!open) setSwitchingHub(false);
        }}
      >
        <DialogContent className="max-w-md">
          <DialogHeader>
            <DialogTitle className="text-sm">
              {isConnected && !switchingHub
                ? "Room Connection"
                : "Connect to Phantom Hub"}
            </DialogTitle>
          </DialogHeader>
          <div className="flex max-h-[75vh] flex-col gap-3 overflow-y-auto pr-1 text-xs">
            {isConnected && (
              <div className="flex flex-col gap-2 rounded-lg border border-border/60 bg-muted/20 p-3">
                <div className="flex items-center justify-between gap-2">
                  <div className="min-w-0">
                    <div className="truncate font-medium text-foreground">
                      {hub || "Current host Hub"}
                      {room ? ` (#${room})` : ""}
                    </div>
                    <div className="text-[11px] text-muted-foreground">
                      {effectiveUser ? (
                        <>
                          Signed in as{" "}
                          <span className="font-mono text-foreground">
                            {effectiveUser}
                          </span>
                          {v2Supported && v2AuthMode === "cookie"
                            ? " (browser session)"
                            : ""}
                        </>
                      ) : (
                        "Active session"
                      )}
                    </div>
                  </div>
                  <span className="inline-flex shrink-0 items-center gap-1.5 rounded-full border border-emerald-500/40 bg-emerald-500/10 px-2 py-0.5 text-[10.5px] font-medium text-emerald-500">
                    <span className="h-1.5 w-1.5 rounded-full bg-emerald-500" />
                    Online
                  </span>
                </div>

                {v2LastError && !v2Supported && (
                  <p className="text-[11px] text-amber-500">{v2LastError}</p>
                )}

                <div className="flex flex-wrap items-center gap-1.5 pt-1">
                  {!standalone && (
                    <Button
                      type="button"
                      size="sm"
                      variant="outline"
                      className="h-7 text-[11px]"
                      onClick={() => setSwitchingHub((v) => !v)}
                    >
                      {switchingHub ? "Hide connect form" : "Switch Hub"}
                    </Button>
                  )}
                  {!isRoomOnly && (
                    <Button
                      type="button"
                      size="sm"
                      variant="ghost"
                      className="h-7 text-[11px]"
                      onClick={() => {
                        setConnectDialogOpen(false);
                        void openSettingsWindow("general");
                      }}
                    >
                      Open Settings
                    </Button>
                  )}
                  {standalone && (
                    <Button
                      type="button"
                      size="sm"
                      variant="ghost"
                      className="ml-auto h-7 text-[11px] text-destructive hover:bg-destructive/10 hover:text-destructive"
                      onClick={() => void handleSignOut()}
                    >
                      Sign out
                    </Button>
                  )}
                  {!standalone && hub && (
                    <Button
                      type="button"
                      size="sm"
                      variant="ghost"
                      className="ml-auto h-7 text-[11px] text-destructive hover:bg-destructive/10 hover:text-destructive"
                      onClick={async () => {
                        await disconnect({ revoke: true });
                        resetV2("main");
                        setActiveTab("chat");
                        setConnectDialogOpen(false);
                      }}
                    >
                      Disconnect
                    </Button>
                  )}
                </div>
              </div>
            )}

            {!standalone && (!isConnected || switchingHub) && (
              <HubConnectForm
                compact
                onConnected={() => {
                  setSwitchingHub(false);
                  setConnectDialogOpen(false);
                }}
              />
            )}
          </div>
        </DialogContent>
      </Dialog>

      {(mentionable.length > 0 || offlineAgents.length > 0) && (
        <div className="flex flex-col gap-1 border-b border-border/60 px-3 py-1.5">
          <div className="flex flex-wrap items-center gap-1">
            {mentionable.map((r) => {
              const tel = telemetryById.get(r.id);
              const badge = formatTelemetryBadge(tel);
              const status = agentStatus(r);
              const dotClass =
                badge.quotaTone === "exhausted" ? "bg-rose-500" : status.dot;
              return (
                <button
                  key={r.id}
                  type="button"
                  onClick={() => insertMention(r)}
                  title={[
                    r.role,
                    r.peer === localPeer
                      ? "on this machine"
                      : `owner/peer: ${r.peer}`,
                    status.label,
                    v2Supported ? badge.tooltip : null,
                  ]
                    .filter(Boolean)
                    .join(" | ")}
                  className="flex items-center gap-1 rounded-full border border-border/60 px-2 py-0.5 text-[11px] hover:bg-foreground/5"
                >
                  <span className={cn("h-1.5 w-1.5 rounded-full", dotClass)} />
                  <span className="text-muted-foreground">{r.peer}/</span>
                  <span>{r.agent}</span>
                  {badge.quotaLabel && (
                    <span
                      className={cn(
                        "ml-0.5 rounded px-1 py-0 text-[9.5px] font-mono leading-tight",
                        badge.quotaTone === "exhausted"
                          ? "bg-rose-500/20 text-rose-300"
                          : badge.quotaTone === "low"
                            ? "bg-amber-500/20 text-amber-300"
                            : "bg-emerald-500/15 text-emerald-300",
                      )}
                    >
                      {badge.quotaLabel}
                    </span>
                  )}
                </button>
              );
            })}
            {offlineAgents.length > 0 && (
              <button
                type="button"
                onClick={() => setShowOfflineRoster((v) => !v)}
                className="rounded-full border border-border/40 px-2 py-0.5 text-[10.5px] text-muted-foreground/80 hover:bg-foreground/5 hover:text-muted-foreground"
              >
                {showOfflineRoster
                  ? `Hide offline (${offlineAgents.length})`
                  : `+${offlineAgents.length} offline`}
              </button>
            )}
          </div>
          {showOfflineRoster && offlineAgents.length > 0 && (
            <div className="flex flex-wrap gap-1 pt-0.5">
              {offlineAgents.map((a) => (
                <span
                  key={a.id}
                  title={a.title}
                  className="inline-flex items-center gap-1 rounded-full border border-border/40 bg-muted/20 px-2 py-0.5 text-[10.5px] text-muted-foreground/75"
                >
                  <span className="h-1.5 w-1.5 rounded-full bg-muted-foreground/40" />
                  {a.label}
                </span>
              ))}
            </div>
          )}
        </div>
      )}

      {v2Supported && (
        <div className="flex flex-wrap items-center gap-1 border-b border-border/60 px-3 py-1">
          {(["chat", "tasks", "decisions", "policy"] as const).map((tab) => {
            const allTasks = Object.values(v2Projection.tasks);
            const activeTasks = allTasks.filter(
              (t) => t.stage !== "done" && t.stage !== "cancelled",
            ).length;
            const allDecisions = Object.values(v2Projection.decisions);
            const pendingDecisions = allDecisions.filter(
              (d) => d.status === "pending",
            ).length;
            return (
              <button
                key={tab}
                type="button"
                onClick={() => setActiveTab(tab)}
                className={cn(
                  "inline-flex items-center gap-1 rounded px-2 py-0.5 text-[11px] font-medium transition-colors",
                  activeTab === tab
                    ? "bg-primary/15 text-primary"
                    : "text-muted-foreground hover:text-foreground",
                )}
              >
                <span>
                  {tab === "chat"
                    ? "Chat"
                    : tab === "tasks"
                      ? "Tasks"
                      : tab === "decisions"
                        ? "Decisions"
                        : "Policy"}
                </span>
                {tab === "tasks" && allTasks.length > 0 && (
                  <span
                    className={cn(
                      "rounded-full px-1.5 py-0 font-mono text-[10px]",
                      activeTasks > 0
                        ? "bg-primary/20 text-primary"
                        : "bg-muted text-muted-foreground",
                    )}
                    title={`${activeTasks} active / ${allTasks.length} total`}
                  >
                    {activeTasks > 0
                      ? `${activeTasks}/${allTasks.length}`
                      : allTasks.length}
                  </span>
                )}
                {tab === "decisions" &&
                  (pendingDecisions > 0 || allDecisions.length > 0) && (
                    <span
                      className={cn(
                        "rounded-full px-1.5 py-0 font-mono text-[10px]",
                        pendingDecisions > 0
                          ? "bg-amber-500/20 text-amber-300"
                          : "bg-muted text-muted-foreground",
                      )}
                      title={`${pendingDecisions} pending / ${allDecisions.length} total`}
                    >
                      {pendingDecisions > 0
                        ? pendingDecisions
                        : `${allDecisions.length} done`}
                    </span>
                  )}
              </button>
            );
          })}
        </div>
      )}

      {v2Supported && activeTab === "tasks" && (
        <div className="min-h-0 flex-1 overflow-y-auto">
          <RoomV2TaskList
            roomId={room || "main"}
            workspaceId={cwd ?? "default"}
            tasks={Object.values(v2Projection.tasks)}
            principal={v2Principal}
            assignees={mentionable.map((r) => r.id)}
            telemetry={v2Telemetry}
            lastError={v2LastError}
            onRequestSchedule={recommendScheduleV2}
            draftSourceMessage={draftSourceMessage}
            onClearDraftSource={() => setDraftSourceMessage(null)}
            focusedTaskId={focusedTaskId}
            canViewMessage={(ref) =>
              Boolean(
                epoch &&
                  ref.epoch === epoch &&
                  messages.some((m) => m.seq === ref.seq),
              )
            }
            onJumpToMessage={(ref) => {
              if (!epoch || ref.epoch !== epoch) return;
              if (!messages.some((m) => m.seq === ref.seq)) return;
              setActiveTab("chat");
              setPeeking(null);
              setHighlightedSeq(ref.seq);
              setTimeout(() => {
                document
                  .querySelector(`[data-room-seq="${ref.seq}"]`)
                  ?.scrollIntoView({ behavior: "smooth", block: "center" });
              }, 0);
            }}
            onDispatch={dispatchV2}
          />
        </div>
      )}

      {v2Supported && activeTab === "decisions" && (
        <div className="min-h-0 flex-1 overflow-y-auto">
          <RoomV2DecisionCenter
            roomId={room || "main"}
            decisions={Object.values(v2Projection.decisions)}
            tasks={Object.values(v2Projection.tasks)}
            principal={v2Principal}
            lastError={v2LastError}
            onDispatch={dispatchV2}
          />
        </div>
      )}

      {v2Supported && activeTab === "policy" && (
        <div className="min-h-0 flex-1 overflow-y-auto p-3">
          <RoomDispatchPolicyPanel
            compact
            authorized={canManageDispatchPolicy}
            unauthorizedReason={dispatchPolicyUnauthorizedReason}
            skipInitialFetch={!canManageDispatchPolicy}
            roomTasks={v2Projection.tasks}
            principal={v2Principal}
            onOpenTask={(taskId) => {
              setFocusedTaskId(taskId);
              setActiveTab("tasks");
            }}
            onOpenManualTaskForm={() => setActiveTab("tasks")}
          />
        </div>
      )}

      {peeking && activeTab === "chat" && (
        <div className="flex min-h-0 flex-1 flex-col">
          <div className="flex items-center gap-2 border-b border-border/60 px-3 py-1.5 text-[11px] text-muted-foreground">
            <span className="truncate">
              {peeking}'s screen | current screen only, read-only
            </span>
            <button
              type="button"
              onClick={() => setPeeking(null)}
              className="ml-auto hover:text-foreground"
            >
              Close
            </button>
          </div>
          <pre className="min-h-0 flex-1 overflow-auto whitespace-pre px-3 py-2 font-mono text-[11px] leading-snug">
            {screen === null
              ? "..."
              : (screen.error ?? (screen.text || "(nothing on screen)"))}
          </pre>
        </div>
      )}

      <Conversation
        className={cn(
          "min-h-0 flex-1",
          (peeking || (v2Supported && activeTab !== "chat")) && "hidden",
        )}
      >
        <ConversationContent className="gap-3 p-3">
          {unavailable ? (
            <div className="mx-auto my-auto flex w-full max-w-xs flex-col items-center gap-3 rounded-lg border border-border/60 bg-card/50 p-4 text-center">
              <div className="flex flex-col gap-1">
                <h3 className="text-sm font-medium text-foreground">
                  Connect to a Phantom Hub
                </h3>
                <p className="text-xs text-muted-foreground">
                  {unavailableReason(unavailable, hub)}
                </p>
              </div>
              <Button
                type="button"
                size="sm"
                className="w-full text-xs"
                onClick={() => {
                  setSwitchingHub(true);
                  setConnectDialogOpen(true);
                }}
              >
                Connect to Hub
              </Button>
            </div>
          ) : messages.length === 0 ? (
            <ConversationEmptyState
              title="Nobody has said anything"
              description="Mention an agent with @name to hand it work."
            />
          ) : (
            <>
              {hasOlder && (
                <div className="flex justify-center pb-1">
                  <button
                    type="button"
                    disabled={loadingOlder}
                    onClick={() => void loadOlder()}
                    className="rounded-full border border-border/60 bg-muted/30 px-3 py-0.5 text-[11px] text-muted-foreground hover:bg-muted/60 hover:text-foreground disabled:opacity-50"
                  >
                    {loadingOlder
                      ? "Loading older messages..."
                      : "Load older messages"}
                  </button>
                </div>
              )}
              {messages.map((m) => {
                const sourceRef: SourceMessageRef | null =
                  v2Supported && epoch && m.kind !== "notice"
                    ? { epoch, seq: m.seq }
                    : null;
                const linkedTasks = sourceRef
                  ? findTasksForMessage(v2Projection, sourceRef.epoch, m.seq)
                  : [];
                const linkableTasks = sourceRef
                  ? Object.values(v2Projection.tasks).filter(
                      (t) =>
                        canLinkMessageToTask(v2Principal, t, sourceRef).allowed,
                    )
                  : [];
                return (
                  <RoomBubble
                    key={m.seq}
                    msg={m}
                    localPeer={localPeer}
                    currentUser={effectiveUser}
                    highlighted={highlightedSeq === m.seq}
                    linkedTasks={linkedTasks}
                    canCreateTask={Boolean(
                      sourceRef && v2Principal?.scopes.includes("task:write"),
                    )}
                    linkableTasks={linkableTasks}
                    linking={linkingSeq === m.seq}
                    onSelectTask={(taskId) => {
                      setFocusedTaskId(taskId);
                      setActiveTab("tasks");
                    }}
                    onCreateTaskFromMessage={
                      sourceRef
                        ? () => void openTaskDraft(m, sourceRef)
                        : undefined
                    }
                    onLinkMessageToTask={
                      sourceRef
                        ? async (task) => {
                            if (linkingSeqRef.current.has(m.seq)) return;
                            linkingSeqRef.current.add(m.seq);
                            setLinkingSeq(m.seq);
                            setLinkError(null);
                            try {
                              const res = await dispatchV2(
                                buildTaskLinkMessageCommand({
                                  roomId: room || "main",
                                  taskId: task.task_id,
                                  expectedVersion: task.version,
                                  sourceMessage: sourceRef,
                                }),
                              );
                              if (!isRoomV2WriteOk(res)) {
                                setLinkError(
                                  formatRoomV2Error(
                                    res?.result,
                                    v2LastError ?? "Failed to link message.",
                                  ),
                                );
                              }
                            } finally {
                              linkingSeqRef.current.delete(m.seq);
                              setLinkingSeq(null);
                            }
                          }
                        : undefined
                    }
                  />
                );
              })}
            </>
          )}
        </ConversationContent>
        <ConversationScrollButton />
      </Conversation>

      {(!v2Supported || activeTab === "chat") &&
        (busy.length > 0 || waiting.length > 0) && (
          <p
            role="status"
            className="px-3 pb-1 text-[11px] text-muted-foreground"
          >
            {busy.length > 0 && (
              <span>
                Working: <PeekLinks ids={busy} onPeek={setPeeking} />{" "}
              </span>
            )}
            {waiting.length > 0 && (
              <span>
                Waiting: <PeekLinks ids={waiting} onPeek={setPeeking} />
              </span>
            )}
          </p>
        )}

      {(!v2Supported || activeTab === "chat") && (
        <div className="border-t border-border/60 px-3 py-2">
          {linkError && (
            <p role="alert" className="mb-1.5 text-[11px] text-destructive">
              {linkError}
            </p>
          )}
          {sendError && (
            <p role="alert" className="mb-1.5 text-[11px] text-destructive">
              not sent: {sendError}
            </p>
          )}
          {attached.length > 0 && (
            <div className="mb-1.5 flex flex-wrap gap-1">
              {attached.map((a) => (
                <button
                  key={a.key}
                  type="button"
                  onClick={() =>
                    setAttached((as) => as.filter((x) => x.key !== a.key))
                  }
                  title="remove"
                  className="rounded border border-border/60 px-1.5 py-0.5 text-[11px] text-muted-foreground hover:text-foreground"
                >
                  {a.name} x
                </button>
              ))}
            </div>
          )}
          {refs.length > 0 && (
            <div className="mb-1.5 flex flex-wrap gap-1">
              {refs.map((r) => (
                <button
                  key={refKey(r)}
                  type="button"
                  onClick={() =>
                    setRefs((rs) => rs.filter((x) => refKey(x) !== refKey(r)))
                  }
                  title="remove"
                  className="rounded border border-border/60 px-1.5 py-0.5 text-[11px] text-muted-foreground hover:text-foreground"
                >
                  {refLabel(r)} x
                </button>
              ))}
            </div>
          )}
          {picking && (
            <ul className="mb-1.5 max-h-32 overflow-y-auto rounded border border-border/50 text-[11px]">
              {handoffs.length === 0 ? (
                <li className="px-2 py-1 text-muted-foreground">
                  nothing in .phantom/handoff/
                </li>
              ) : (
                handoffs.map((f) => (
                  <li key={f}>
                    <button
                      type="button"
                      onClick={() => {
                        const r: RoomRef = {
                          kind: "handoff",
                          peer: localPeer,
                          file: f,
                        };
                        setRefs((rs) =>
                          rs.some((x) => refKey(x) === refKey(r))
                            ? rs
                            : [...rs, r],
                        );
                        setPicking(false);
                      }}
                      className="w-full px-2 py-1 text-left hover:bg-foreground/5"
                    >
                      {f}
                    </button>
                  </li>
                ))
              )}
            </ul>
          )}
          <div className="flex items-end gap-1.5">
            <button
              type="button"
              onClick={() => fileRef.current?.click()}
              title="Attach a text file from this device"
              className="shrink-0 rounded border border-border/60 px-2 py-1 text-xs hover:bg-foreground/5"
            >
              File
            </button>
            <input
              ref={fileRef}
              type="file"
              multiple
              hidden
              accept="text/*,.md,.txt,.log,.json,.csv,.yaml,.yml,.toml,.xml,.html,.css,.js,.ts,.py,.rs,.go,.sh,.sql"
              onChange={(e) => {
                void attachFiles([...(e.target.files ?? [])]);
                e.target.value = "";
              }}
            />
            {!hub && (
              <button
                type="button"
                onClick={() => void openPicker()}
                title="Attach a handoff file"
                className="shrink-0 rounded border border-border/60 px-2 py-1 text-xs hover:bg-foreground/5"
              >
                +
              </button>
            )}
            <textarea
              ref={inputRef}
              value={text}
              onChange={(e) => setText(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter" && !e.shiftKey) {
                  e.preventDefault();
                  void submit();
                }
              }}
              rows={1}
              placeholder="Say something... (@agent to hand it work)"
              className="min-w-0 flex-1 resize-none overflow-y-auto rounded border border-border/60 bg-transparent px-2 py-1 text-xs leading-snug outline-none focus:border-primary/50 [field-sizing:content] max-h-32"
            />
            <button
              type="button"
              disabled={(!text.trim() && attached.length === 0) || sending}
              onClick={() => void submit()}
              className="shrink-0 rounded border border-primary/45 px-2 py-1 text-xs font-medium hover:bg-primary/10 disabled:opacity-40"
            >
              Send
            </button>
          </div>
        </div>
      )}
    </div>
  );
}

function unavailableReason(reason: string, hub: string | null): string {
  if (hub) return `Could not reach the room at ${hub}: ${reason}`;
  if (/unknown command|not found/i.test(reason)) {
    return "Sign in or paste a pair code to connect this desktop app to your Phantom Hub.";
  }
  return reason;
}

function agentStatus(r: RosterEntry): { label: string; dot: string } {
  if (!r.running)
    return { label: "not running", dot: "bg-muted-foreground/40" };
  switch (r.state) {
    case "working":
    case "started":
      return { label: "working", dot: "bg-amber-500 animate-pulse" };
    case "attention":
      return { label: "waiting for someone", dot: "bg-orange-500" };
    case "exited":
      return { label: "CLI exited (start it again)", dot: "bg-destructive/70" };
    default:
      return { label: "idle", dot: "bg-green-500" };
  }
}

function PeekLinks({
  ids,
  onPeek,
}: {
  ids: string[];
  onPeek: (id: string) => void;
}) {
  return ids.map((id, i) => (
    <span key={id}>
      {i > 0 && ", "}
      <button
        type="button"
        onClick={() => onPeek(id)}
        title="See what its screen shows"
        className="underline decoration-dotted underline-offset-2 hover:text-foreground"
      >
        {id}
      </button>
    </span>
  ));
}

function refKey(r: RoomRef): string {
  return r.kind === "handoff" ? `h:${r.peer}:${r.file}` : `b:${r.peer}:${r.id}`;
}

function refLabel(r: RoomRef): string {
  return r.kind === "handoff" ? r.file : `blob ${r.id.slice(0, 8)}`;
}

function RoomBubble({
  msg,
  localPeer,
  currentUser,
  highlighted = false,
  linkedTasks = [],
  canCreateTask = false,
  linkableTasks = [],
  linking = false,
  onSelectTask,
  onCreateTaskFromMessage,
  onLinkMessageToTask,
}: {
  msg: RoomMsg;
  localPeer: string;
  currentUser: string | null;
  highlighted?: boolean;
  linkedTasks?: TaskView[];
  canCreateTask?: boolean;
  linkableTasks?: TaskView[];
  linking?: boolean;
  onSelectTask?: (taskId: string) => void;
  onCreateTaskFromMessage?: () => void;
  onLinkMessageToTask?: (task: TaskView) => Promise<void>;
}) {
  if (msg.kind === "notice") {
    return (
      <p className="max-w-[90%] self-center text-center text-[11px] text-muted-foreground">
        <span className="font-medium">{msg.from.peer}</span> | {msg.text}
      </p>
    );
  }
  const mine =
    msg.from.agent === null &&
    (msg.from.peer === localPeer ||
      (currentUser !== null && msg.from.peer === currentUser));
  return (
    <div
      data-room-seq={msg.seq}
      className={cn(
        "flex flex-col gap-1 rounded-md transition-colors",
        mine && "ml-auto max-w-[85%] items-end",
        highlighted && "bg-primary/10 p-1 ring-1 ring-primary/40",
      )}
    >
      {!mine && (
        <span className="text-[11px] font-medium text-muted-foreground">
          {formatParticipantLabel(msg.from)}
        </span>
      )}
      <div
        className={cn(
          "flex w-fit max-w-full flex-col gap-1 overflow-hidden text-[12px] leading-relaxed",
          mine && "rounded-2xl rounded-br-sm bg-muted/70 px-3 py-2",
        )}
      >
        <span className="whitespace-pre-wrap break-words">{msg.text}</span>
        {msg.refs.length > 0 && (
          <span className="text-[11px] text-muted-foreground">
            {msg.refs.map(refLabel).join(" | ")}
          </span>
        )}
      </div>
      {(linkedTasks.length > 0 || canCreateTask) && (
        <div className="flex flex-wrap items-center gap-1 text-[10px]">
          {linkedTasks.map((t) => (
            <button
              key={t.task_id}
              type="button"
              onClick={() => onSelectTask?.(t.task_id)}
              title={`Open task ${t.task_id} (${t.stage})`}
              className="rounded border border-primary/35 bg-primary/10 px-1.5 py-0.5 font-mono text-primary hover:bg-primary/20"
            >
              {t.task_id} · {t.stage}
            </button>
          ))}
          {canCreateTask && onCreateTaskFromMessage && (
            <button
              type="button"
              onClick={onCreateTaskFromMessage}
              className="rounded border border-border/60 px-1.5 py-0.5 text-muted-foreground hover:bg-foreground/5 hover:text-foreground"
            >
              + Task
            </button>
          )}
          {canCreateTask && linkableTasks.length > 0 && onLinkMessageToTask && (
            <select
              aria-label={`Link message #${msg.seq} to task`}
              disabled={linking}
              defaultValue=""
              onChange={(e) => {
                const tid = e.target.value;
                e.target.value = "";
                const target = linkableTasks.find((t) => t.task_id === tid);
                if (target) void onLinkMessageToTask(target);
              }}
              className="rounded border border-border/60 bg-background px-1 py-0.5 text-[10px] text-muted-foreground outline-none hover:text-foreground disabled:opacity-50"
            >
              <option value="" disabled>
                {linking ? "Linking..." : "Link task..."}
              </option>
              {linkableTasks.map((t) => (
                <option key={t.task_id} value={t.task_id}>
                  {t.task_id}
                </option>
              ))}
            </select>
          )}
        </div>
      )}
    </div>
  );
}
