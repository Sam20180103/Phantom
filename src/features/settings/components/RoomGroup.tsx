import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Textarea } from "@/components/ui/textarea";
import { HubConnectForm } from "@/features/room/components/HubConnectForm";
import { RoomDispatchPolicyPanel } from "@/features/room/components/RoomDispatchPolicyPanel";
import {
  type AuthMeResponse,
  createPairCode,
  fetchAuthMe,
  fetchPeerStatus,
  getRoomSessionMeta,
  joinPeerLive,
  leavePeerLive,
  type PairCodeResponse,
  type PeerLinkStatus,
  resolveHubHttpBase,
} from "@/features/room/lib/hubApi";
import { parsePeerPairString } from "@/features/room/lib/pairCode";
import { useRoomStore } from "@/features/room/store/roomStore";
import { useRoomV2Store } from "@/features/room/store/roomV2Store";
import { usePreferencesStore } from "@/features/settings/preferences";
import { cn } from "@/lib/utils";
import { isTauri } from "@tauri-apps/api/core";
import { useCallback, useEffect, useMemo, useState } from "react";

export function RoomGroup() {
  const savedHubUrl = usePreferencesStore((s) => s.roomHubUrl);
  const storeHub = useRoomStore((s) => s.hub);
  const hub = storeHub || savedHubUrl.trim() || null;
  const sessionMeta = getRoomSessionMeta();
  const room =
    useRoomStore((s) => s.room) ||
    (sessionMeta?.hubUrl === hub ? (sessionMeta.room ?? "") : "");
  const currentUser =
    useRoomStore((s) => s.currentUser) ||
    (sessionMeta?.hubUrl === hub ? (sessionMeta.user ?? null) : null);
  const currentRole =
    useRoomStore((s) => s.currentRole) ||
    (sessionMeta?.hubUrl === hub ? (sessionMeta.role ?? null) : null);
  const unavailable = useRoomStore((s) => s.unavailable);
  const disconnect = useRoomStore((s) => s.disconnect);
  const reconnect = useRoomStore((s) => s.reconnect);

  const v2Principal = useRoomV2Store((s) => s.principal);
  const v2Tasks = useRoomV2Store((s) => s.projection.tasks);
  const resetV2 = useRoomV2Store((s) => s.reset);
  const initV2 = useRoomV2Store((s) => s.init);

  const [authMe, setAuthMe] = useState<AuthMeResponse | null>(null);
  const [pairCode, setPairCode] = useState<PairCodeResponse | null>(null);
  const [pairBusy, setPairBusy] = useState(false);
  const [pairCopied, setPairCopied] = useState(false);
  const [pairError, setPairError] = useState<string | null>(null);
  const [disconnectBusy, setDisconnectBusy] = useState(false);
  const [switchFormOpen, setSwitchFormOpen] = useState(false);

  // Hot Peer Node state (when running in browser against a phantom-server)
  const [peerStatus, setPeerStatus] = useState<PeerLinkStatus | null>(null);
  const [peerPairInput, setPeerPairInput] = useState("");
  const [peerNameInput, setPeerNameInput] = useState("");
  const [peerBusy, setPeerBusy] = useState(false);
  const [peerError, setPeerError] = useState<string | null>(null);
  const [peerFormOpen, setPeerFormOpen] = useState(false);

  const refreshPeerStatus = useCallback(async () => {
    if (isTauri()) return;
    try {
      const status = await fetchPeerStatus();
      setPeerStatus(status);
    } catch {
      setPeerStatus(null);
    }
  }, []);

  useEffect(() => {
    let alive = true;
    if (!hub && isTauri()) {
      setAuthMe(null);
      return;
    }
    void fetchAuthMe(hub)
      .then((me) => {
        if (alive) setAuthMe(me);
      })
      .catch(() => {
        if (alive) setAuthMe(null);
      });
    return () => {
      alive = false;
    };
  }, [hub]);

  useEffect(() => {
    void refreshPeerStatus();
  }, [refreshPeerStatus]);

  const effectiveUser =
    authMe?.username ?? v2Principal?.principal_id ?? currentUser;
  const effectiveRole = authMe?.role ?? currentRole;
  const isConnected = !unavailable && Boolean(room || hub || !isTauri());
  const canGeneratePairCode = Boolean(authMe?.authenticated);
  const sameOriginHub =
    !isTauri() &&
    (!hub ||
      (typeof window !== "undefined" &&
        resolveHubHttpBase(hub) === window.location.origin));
  const canManageDispatchPolicy =
    sameOriginHub && Boolean(authMe?.authenticated) && authMe?.role === "admin";
  const dispatchPolicyUnauthorizedReason = !sameOriginHub
    ? "Same-origin Hub browser admin session is required to manage dispatch policy."
    : !authMe?.authenticated
      ? "Sign in as a Hub admin to view or modify collaboration dispatch policy."
      : `Admin role required to manage dispatch policy (signed in as ${authMe.role ?? "member"}).`;

  const parsedPeerPair = useMemo(
    () => (peerPairInput.trim() ? parsePeerPairString(peerPairInput) : null),
    [peerPairInput],
  );

  const handleCopyPairCode = async () => {
    setPairBusy(true);
    setPairError(null);
    setPairCopied(false);
    try {
      const res = await createPairCode(hub);
      setPairCode(res);
      if (typeof navigator !== "undefined" && navigator.clipboard?.writeText) {
        await navigator.clipboard.writeText(res.pairString);
        setPairCopied(true);
      }
    } catch (e) {
      setPairError(e instanceof Error ? e.message : String(e));
    } finally {
      setPairBusy(false);
    }
  };

  const handleDisconnect = async () => {
    setDisconnectBusy(true);
    try {
      await disconnect({ revoke: true });
      resetV2("main");
      setAuthMe(null);
      setPairCode(null);
    } finally {
      setDisconnectBusy(false);
    }
  };

  const handleJoinPeer = async (e: React.FormEvent) => {
    e.preventDefault();
    const parsed = parsePeerPairString(peerPairInput);
    if (!parsed.ok) {
      setPeerError(parsed.error);
      return;
    }
    setPeerBusy(true);
    setPeerError(null);
    try {
      const next = await joinPeerLive(
        peerPairInput,
        peerNameInput.trim() || undefined,
      );
      setPeerStatus(next);
      setPeerPairInput("");
      setPeerNameInput("");
      setPeerFormOpen(false);
      await reconnect();
      resetV2(next.room || "main");
      await initV2(next.room || "main");
      setTimeout(() => void refreshPeerStatus(), 1500);
    } catch (err) {
      setPeerError(err instanceof Error ? err.message : String(err));
    } finally {
      setPeerBusy(false);
    }
  };

  const handleLeavePeer = async () => {
    setPeerBusy(true);
    setPeerError(null);
    try {
      const next = await leavePeerLive();
      setPeerStatus(next);
      await reconnect();
      resetV2(next.room || "main");
      await initV2(next.room || "main");
    } catch (err) {
      setPeerError(err instanceof Error ? err.message : String(err));
    } finally {
      setPeerBusy(false);
    }
  };

  const showConnectForm = !isConnected || switchFormOpen;

  return (
    <div className="flex flex-col gap-3">
      <span className="text-[11px] font-medium tracking-tight text-muted-foreground">
        Room &amp; Hub Connection
      </span>

      <div className="flex flex-col gap-3 rounded-lg border border-border/60 bg-card/40 p-3.5">
        <div className="flex flex-wrap items-center justify-between gap-2 border-b border-border/50 pb-2.5">
          <div className="flex min-w-0 flex-col gap-0.5">
            <div className="flex items-center gap-2 text-xs font-medium text-foreground">
              <span className="truncate">
                {hub
                  ? hub
                  : isTauri()
                    ? "Not connected to a Hub"
                    : "Current host Hub"}
              </span>
              {room && (
                <span className="rounded bg-muted px-1.5 py-0.5 font-mono text-[10.5px] text-muted-foreground">
                  #{room}
                </span>
              )}
            </div>
            <div className="flex flex-wrap items-center gap-2 text-[11px] text-muted-foreground">
              {effectiveUser ? (
                <span>
                  Signed in as{" "}
                  <strong className="font-mono font-medium text-foreground">
                    {effectiveUser}
                  </strong>
                  {effectiveRole ? ` (${effectiveRole})` : ""}
                </span>
              ) : (
                <span>No active user session</span>
              )}
            </div>
          </div>

          <StatusBadge
            label={isConnected ? "Connected" : "Offline"}
            active={isConnected}
          />
        </div>

        <div className="flex flex-wrap items-center gap-2">
          {canGeneratePairCode && (
            <Button
              type="button"
              size="sm"
              variant="outline"
              disabled={pairBusy}
              onClick={() => void handleCopyPairCode()}
              className="h-7 text-[11.5px]"
            >
              {pairBusy
                ? "Generating..."
                : pairCopied
                  ? "Device pair code copied"
                  : "Copy Device Pair Code"}
            </Button>
          )}
          {isConnected && (
            <Button
              type="button"
              size="sm"
              variant="ghost"
              onClick={() => setSwitchFormOpen((v) => !v)}
              className="h-7 text-[11.5px]"
            >
              {switchFormOpen ? "Hide Hub login" : "Switch Hub"}
            </Button>
          )}
          {hub && (
            <Button
              type="button"
              size="sm"
              variant="outline"
              disabled={disconnectBusy}
              onClick={() => void handleDisconnect()}
              className="h-7 border-destructive/40 text-[11.5px] text-destructive hover:bg-destructive/10"
            >
              {disconnectBusy ? "Disconnecting..." : "Disconnect & revoke"}
            </Button>
          )}
        </div>

        {pairCode && (
          <div className="flex flex-col gap-1 rounded border border-border/60 bg-background/80 p-2 text-[11px]">
            <div className="flex items-center justify-between gap-2">
              <span className="font-medium text-foreground">
                One-time device pair string (valid 10 min)
              </span>
              <Button
                type="button"
                size="sm"
                variant="ghost"
                className="h-6 px-2 text-[10.5px]"
                onClick={() => {
                  void navigator.clipboard
                    ?.writeText(pairCode.pairString)
                    .then(() => setPairCopied(true));
                }}
              >
                {pairCopied ? "Copied" : "Copy"}
              </Button>
            </div>
            <code className="break-all font-mono text-[10.5px] text-muted-foreground">
              {pairCode.pairString}
            </code>
          </div>
        )}

        {pairError && (
          <p className="text-[11px] text-destructive">{pairError}</p>
        )}

        {unavailable && (
          <p className="text-[11px] text-amber-500">{unavailable}</p>
        )}

        {showConnectForm && (
          <HubConnectForm onConnected={() => setSwitchFormOpen(false)} />
        )}
      </div>

      <RoomDispatchPolicyPanel
        authorized={canManageDispatchPolicy}
        unauthorizedReason={dispatchPolicyUnauthorizedReason}
        skipInitialFetch={!canManageDispatchPolicy}
        roomTasks={v2Tasks}
        principal={v2Principal}
      />

      {!isTauri() && peerStatus && (
        <div className="flex flex-col gap-3 rounded-lg border border-border/60 bg-card/40 p-3.5 text-xs">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <div className="flex min-w-0 flex-col gap-0.5">
              <span className="font-medium text-foreground">
                Peer Server Link (This Machine)
              </span>
              <span className="text-[11px] text-muted-foreground">
                {peerStatus.mode === "peer"
                  ? `Linked as peer "${peerStatus.peerName}" to ${peerStatus.hubUrl} (#${peerStatus.room})`
                  : "Running as standalone Hub. Paste a Peer Pair Code from another Hub to join live without restarting."}
              </span>
            </div>
            <div className="flex items-center gap-1.5">
              {peerStatus.mode === "peer" ? (
                <>
                  <StatusBadge
                    label={peerStatus.connected ? "Peer online" : "Connecting"}
                    active={peerStatus.connected}
                  />
                  <Button
                    type="button"
                    size="sm"
                    variant="ghost"
                    className="h-7 px-2 text-[11px]"
                    onClick={() => void refreshPeerStatus()}
                  >
                    Refresh
                  </Button>
                  <Button
                    type="button"
                    size="sm"
                    variant="outline"
                    disabled={peerBusy}
                    onClick={() => void handleLeavePeer()}
                    className="h-7 border-destructive/40 text-[11px] text-destructive hover:bg-destructive/10"
                  >
                    {peerBusy ? "Leaving..." : "Leave Hub"}
                  </Button>
                </>
              ) : (
                <Button
                  type="button"
                  size="sm"
                  variant="outline"
                  onClick={() => setPeerFormOpen((v) => !v)}
                  className="h-7 text-[11px]"
                >
                  {peerFormOpen ? "Cancel" : "Join Hub as Peer"}
                </Button>
              )}
            </div>
          </div>

          {peerStatus.mode === "peer" && peerStatus.lastError && (
            <p className="rounded border border-amber-500/40 bg-amber-500/10 px-2.5 py-1.5 text-[11px] text-amber-500">
              {peerStatus.lastError}
            </p>
          )}

          {peerError && (
            <p className="rounded border border-destructive/40 bg-destructive/10 px-2.5 py-1.5 text-[11px] text-destructive">
              {peerError}
            </p>
          )}

          {peerStatus.mode === "hub" && peerFormOpen && (
            <form
              onSubmit={(e) => void handleJoinPeer(e)}
              className="flex flex-col gap-2 border-t border-border/50 pt-2.5"
            >
              <div className="flex flex-col gap-1">
                <span className="text-[11px] text-muted-foreground">
                  Peer Pair Code from target Hub
                </span>
                <Textarea
                  value={peerPairInput}
                  onChange={(e) => setPeerPairInput(e.target.value)}
                  placeholder="phantom-peer://..."
                  rows={2}
                  spellCheck={false}
                  className="min-h-14 resize-none font-mono text-[11px]"
                />
                {parsedPeerPair?.ok && (
                  <div className="rounded border border-emerald-500/30 bg-emerald-500/10 px-2.5 py-1.5 text-[11px]">
                    Hub:{" "}
                    <span className="font-mono">{parsedPeerPair.data.url}</span>
                    {parsedPeerPair.data.peerName
                      ? ` | Suggested name: ${parsedPeerPair.data.peerName}`
                      : ""}
                  </div>
                )}
                {parsedPeerPair && !parsedPeerPair.ok && (
                  <p className="text-[11px] text-destructive">
                    {parsedPeerPair.error}
                  </p>
                )}
              </div>

              <div className="flex flex-col gap-1">
                <span className="text-[11px] text-muted-foreground">
                  Peer Name (optional, defaults to hostname)
                </span>
                <Input
                  value={peerNameInput}
                  onChange={(e) => setPeerNameInput(e.target.value)}
                  placeholder="e.g. mac-studio, node13"
                  spellCheck={false}
                  className="h-8 text-xs"
                />
              </div>

              <div className="flex justify-end">
                <Button
                  type="submit"
                  size="sm"
                  disabled={peerBusy || !peerPairInput.trim()}
                  className="h-7 text-[11px]"
                >
                  {peerBusy ? "Pairing & connecting..." : "Pair & Connect Live"}
                </Button>
              </div>
            </form>
          )}
        </div>
      )}
    </div>
  );
}

function StatusBadge({ label, active }: { label: string; active: boolean }) {
  return (
    <span
      className={cn(
        "inline-flex items-center gap-1.5 rounded-full border px-2 py-0.5 text-[10.5px] font-medium",
        active
          ? "border-emerald-500/40 bg-emerald-500/10 text-emerald-500"
          : "border-border/60 bg-muted/30 text-muted-foreground",
      )}
    >
      <span
        className={cn(
          "h-1.5 w-1.5 rounded-full",
          active ? "bg-emerald-500" : "bg-muted-foreground/50",
        )}
      />
      {label}
    </span>
  );
}
