import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select";
import { formatTimestamp } from "@/features/agents/lib/externalAgentSnippets";
import {
  createInvite,
  createPairCode,
  createPeerPairCode,
  createUser,
  fetchAuthMe,
  getRoomSessionMeta,
  listDevices,
  listInvites,
  listPeers,
  listUsers,
  resolveHubHttpBase,
  revokeDevice,
  revokePeer,
  updateUser,
  type AuthMeResponse,
  type HubInvite,
  type HubUser,
  type HubUserRole,
  type PairCodeResponse,
  type PeerPairCodeResponse,
  type RoomDevice,
  type RoomPeer,
} from "@/features/room/lib/hubApi";
import { useRoomStore } from "@/features/room/store/roomStore";
import { usePreferencesStore } from "@/features/settings/preferences";
import { cn } from "@/lib/utils";
import { isTauri } from "@tauri-apps/api/core";
import { useCallback, useEffect, useState } from "react";

const ROLES: HubUserRole[] = ["admin", "member", "room-only"];

function buildInviteUrl(invite: HubInvite, hub: string | null): string {
  if (invite.inviteUrl) return invite.inviteUrl;
  const base = resolveHubHttpBase(hub);
  if (!invite.code) return "";
  return base ? `${base}/invite/${invite.code}` : `/invite/${invite.code}`;
}

export function TeamDevicesGroup() {
  const savedHubUrl = usePreferencesStore((s) => s.roomHubUrl);
  const storeHub = useRoomStore((s) => s.hub);
  const hub = storeHub || savedHubUrl.trim() || null;
  const sessionMeta = getRoomSessionMeta();
  const currentDeviceId =
    useRoomStore((s) => s.deviceId) ||
    (sessionMeta?.hubUrl === hub ? (sessionMeta.deviceId ?? null) : null);

  const [authMe, setAuthMe] = useState<AuthMeResponse | null>(null);
  const [devices, setDevices] = useState<RoomDevice[]>([]);
  const [peers, setPeers] = useState<RoomPeer[]>([]);
  const [users, setUsers] = useState<HubUser[]>([]);
  const [invites, setInvites] = useState<HubInvite[]>([]);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const [generatedPair, setGeneratedPair] = useState<PairCodeResponse | null>(
    null,
  );
  const [pairCopied, setPairCopied] = useState(false);
  const [pairBusy, setPairBusy] = useState(false);

  const [peerNameDraft, setPeerNameDraft] = useState("");
  const [generatedPeerPair, setGeneratedPeerPair] =
    useState<PeerPairCodeResponse | null>(null);
  const [peerPairCopied, setPeerPairCopied] = useState<"code" | "cli" | null>(
    null,
  );
  const [peerPairBusy, setPeerPairBusy] = useState(false);

  // Direct Add Member form (Admin)
  const [addMemberOpen, setAddMemberOpen] = useState(false);
  const [newUsername, setNewUsername] = useState("");
  const [newDisplayName, setNewDisplayName] = useState("");
  const [newPassword, setNewPassword] = useState("");
  const [newRole, setNewRole] = useState<HubUserRole>("member");
  const [addMemberBusy, setAddMemberBusy] = useState(false);
  const [createdMemberHint, setCreatedMemberHint] = useState<string | null>(
    null,
  );

  const [inviteRole, setInviteRole] = useState<HubUserRole>("member");
  const [createdInviteUrl, setCreatedInviteUrl] = useState<string | null>(null);
  const [inviteCopied, setInviteCopied] = useState(false);
  const [inviteBusy, setInviteBusy] = useState(false);

  const canQuery = Boolean(hub || !isTauri());

  const refresh = useCallback(async () => {
    if (!canQuery) {
      setAuthMe(null);
      setDevices([]);
      setPeers([]);
      setUsers([]);
      setInvites([]);
      return;
    }
    setLoading(true);
    setError(null);
    try {
      const me = await fetchAuthMe(hub);
      setAuthMe(me);
      if (!me.authenticated) {
        setDevices([]);
        setPeers([]);
        setUsers([]);
        setInvites([]);
        return;
      }
      const [devList, peerList] = await Promise.all([
        listDevices(hub),
        listPeers(hub).catch(() => []),
      ]);
      setDevices(devList);
      setPeers(peerList);

      if (me.role === "admin") {
        const [uList, iList] = await Promise.all([
          listUsers(hub),
          listInvites(hub),
        ]);
        setUsers(uList);
        setInvites(iList);
      } else {
        setUsers([]);
        setInvites([]);
      }
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    } finally {
      setLoading(false);
    }
  }, [canQuery, hub]);

  useEffect(() => {
    void refresh();
  }, [refresh]);

  if (!canQuery) return null;
  if (!authMe?.authenticated && !error) return null;

  const isAdmin = authMe?.role === "admin";
  const canPairPeers =
    Boolean(authMe?.authenticated) && authMe?.role !== "room-only";
  const loginBase = resolveHubHttpBase(hub) || "this Hub";

  const handleGeneratePairCode = async () => {
    setPairBusy(true);
    setPairCopied(false);
    setError(null);
    try {
      const res = await createPairCode(hub);
      setGeneratedPair(res);
      if (typeof navigator !== "undefined" && navigator.clipboard?.writeText) {
        await navigator.clipboard.writeText(res.pairString);
        setPairCopied(true);
      }
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    } finally {
      setPairBusy(false);
    }
  };

  const handleGeneratePeerPairCode = async () => {
    setPeerPairBusy(true);
    setPeerPairCopied(null);
    setError(null);
    try {
      const res = await createPeerPairCode(peerNameDraft.trim() || undefined, hub);
      setGeneratedPeerPair(res);
      setPeerNameDraft("");
      if (typeof navigator !== "undefined" && navigator.clipboard?.writeText) {
        await navigator.clipboard.writeText(res.pairString);
        setPeerPairCopied("code");
      }
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    } finally {
      setPeerPairBusy(false);
    }
  };

  const handleRevokeDevice = async (id: string) => {
    setError(null);
    try {
      await revokeDevice(id, hub);
      setDevices((prev) => prev.filter((d) => d.id !== id));
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    }
  };

  const handleRevokePeer = async (id: string) => {
    setError(null);
    try {
      await revokePeer(id, hub);
      setPeers((prev) => prev.filter((p) => p.id !== id));
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    }
  };

  const handleCreateMember = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!newUsername.trim() || newPassword.length < 6) {
      setError("Enter a username and a password of at least 6 characters.");
      return;
    }
    setAddMemberBusy(true);
    setError(null);
    setCreatedMemberHint(null);
    try {
      const created = await createUser(
        {
          username: newUsername.trim(),
          displayName: newDisplayName.trim() || undefined,
          password: newPassword,
          role: newRole,
        },
        hub,
      );
      setUsers((prev) => [...prev, created]);
      setCreatedMemberHint(
        `Account "${created.username}" (${created.role}) created. They can sign in at ${loginBase}/login or via Account Login in Phantom Desktop.`,
      );
      setNewUsername("");
      setNewDisplayName("");
      setNewPassword("");
      setAddMemberOpen(false);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setAddMemberBusy(false);
    }
  };

  const handleUpdateUser = async (
    userId: string,
    patch: { role?: HubUserRole; disabled?: boolean },
  ) => {
    setError(null);
    try {
      const updated = await updateUser(userId, patch, hub);
      setUsers((prev) => prev.map((u) => (u.id === userId ? updated : u)));
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    }
  };

  const handleCreateInvite = async () => {
    setInviteBusy(true);
    setInviteCopied(false);
    setError(null);
    try {
      const created = await createInvite(inviteRole, hub);
      const url = buildInviteUrl(created, hub);
      setCreatedInviteUrl(url || created.code || null);
      if (
        url &&
        typeof navigator !== "undefined" &&
        navigator.clipboard?.writeText
      ) {
        await navigator.clipboard.writeText(url);
        setInviteCopied(true);
      }
      const nextInvites = await listInvites(hub).catch(() => invites);
      setInvites(nextInvites);
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    } finally {
      setInviteBusy(false);
    }
  };

  const peerCliCommand = generatedPeerPair
    ? `phantom-server join "${generatedPeerPair.pairString}"`
    : "";

  return (
    <div className="flex flex-col gap-3">
      <div className="flex items-center justify-between">
        <span className="text-[11px] font-medium tracking-tight text-muted-foreground">
          Team, Devices &amp; Peer Nodes
        </span>
        <Button
          type="button"
          size="sm"
          variant="ghost"
          disabled={loading}
          onClick={() => void refresh()}
          className="h-6 px-2 text-[11px]"
        >
          {loading ? "Refreshing..." : "Refresh"}
        </Button>
      </div>

      <div className="flex flex-col gap-4 rounded-lg border border-border/60 bg-card/40 p-3.5 text-xs">
        {error && (
          <p className="rounded border border-destructive/40 bg-destructive/10 px-2.5 py-1.5 text-[11px] text-destructive">
            {error}
          </p>
        )}

        {/* Peer Servers Section */}
        <section className="flex flex-col gap-2">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <div className="flex flex-col">
              <span className="text-xs font-medium text-foreground">
                Peer Servers (Nodes)
              </span>
              <span className="text-[11px] text-muted-foreground">
                Connect other machines running phantom-server with a one-time
                Peer Pair Code (no config.yaml edits or Hub restart).
              </span>
            </div>
            {canPairPeers && (
              <div className="flex items-center gap-1.5">
                <Input
                  value={peerNameDraft}
                  onChange={(e) => setPeerNameDraft(e.target.value)}
                  placeholder="Optional node name"
                  spellCheck={false}
                  className="h-7 w-36 text-[11px]"
                />
                <Button
                  type="button"
                  size="sm"
                  variant="outline"
                  disabled={peerPairBusy}
                  onClick={() => void handleGeneratePeerPairCode()}
                  className="h-7 text-[11px]"
                >
                  {peerPairBusy ? "Generating..." : "Generate Peer Pair Code"}
                </Button>
              </div>
            )}
          </div>

          {generatedPeerPair && (
            <div className="flex flex-col gap-2 rounded border border-emerald-500/30 bg-emerald-500/10 p-2.5 text-[11px]">
              <div className="flex items-center justify-between gap-2">
                <span className="font-medium text-foreground">
                  Paste in Peer's Settings &gt; Peer Server Link (expires{" "}
                  {formatTimestamp(generatedPeerPair.expiresAt)})
                </span>
                <div className="flex items-center gap-1">
                  <Button
                    type="button"
                    size="sm"
                    variant="ghost"
                    className="h-6 px-2 text-[10.5px]"
                    onClick={() => {
                      void navigator.clipboard
                        ?.writeText(generatedPeerPair.pairString)
                        .then(() => setPeerPairCopied("code"));
                    }}
                  >
                    {peerPairCopied === "code" ? "Copied" : "Copy code"}
                  </Button>
                  <Button
                    type="button"
                    size="sm"
                    variant="ghost"
                    className="h-6 px-2 text-[10.5px]"
                    onClick={() => {
                      void navigator.clipboard
                        ?.writeText(peerCliCommand)
                        .then(() => setPeerPairCopied("cli"));
                    }}
                  >
                    {peerPairCopied === "cli" ? "Copied CLI" : "Copy CLI"}
                  </Button>
                </div>
              </div>
              <code className="break-all font-mono text-[10.5px] text-foreground">
                {generatedPeerPair.pairString}
              </code>
              <span className="font-mono text-[10px] text-muted-foreground">
                Headless CLI: {peerCliCommand}
              </span>
            </div>
          )}

          {peers.length === 0 ? (
            <p className="rounded border border-dashed border-border/60 px-3 py-3 text-center text-[11px] text-muted-foreground">
              No peer servers paired yet.
            </p>
          ) : (
            <ul className="flex flex-col gap-1.5">
              {peers.map((peer) => {
                const canRevoke =
                  isAdmin || peer.ownerUserId === authMe?.userId;
                return (
                  <li
                    key={peer.id}
                    className="flex items-center justify-between gap-2 rounded-md border border-border/60 bg-background/60 px-2.5 py-2"
                  >
                    <div className="flex min-w-0 flex-col">
                      <div className="flex items-center gap-1.5">
                        <span
                          className={cn(
                            "h-1.5 w-1.5 rounded-full",
                            peer.online
                              ? "bg-emerald-500"
                              : "bg-muted-foreground/40",
                          )}
                        />
                        <span className="truncate font-mono font-medium text-foreground">
                          {peer.peerName}
                        </span>
                        <span className="rounded bg-muted/60 px-1.5 py-0.5 text-[10px] text-muted-foreground">
                          {peer.online
                            ? `Online (${peer.agentCount} agents)`
                            : "Offline"}
                        </span>
                      </div>
                      <span className="text-[10.5px] text-muted-foreground">
                        Owner: {peer.owner} | Last seen:{" "}
                        {formatTimestamp(peer.lastSeenAt)}
                      </span>
                    </div>
                    {canRevoke && (
                      <Button
                        type="button"
                        size="sm"
                        variant="ghost"
                        onClick={() => void handleRevokePeer(peer.id)}
                        className="h-7 shrink-0 px-2 text-[11px] text-destructive hover:bg-destructive/10 hover:text-destructive"
                      >
                        Revoke
                      </Button>
                    )}
                  </li>
                );
              })}
            </ul>
          )}
        </section>

        {/* Paired Devices Section */}
        <section className="flex flex-col gap-2 border-t border-border/50 pt-3">
          <div className="flex items-center justify-between gap-2">
            <div className="flex flex-col">
              <span className="text-xs font-medium text-foreground">
                Paired Devices
              </span>
              <span className="text-[11px] text-muted-foreground">
                Desktop and mobile clients linked to your account.
              </span>
            </div>
            <Button
              type="button"
              size="sm"
              variant="outline"
              disabled={pairBusy}
              onClick={() => void handleGeneratePairCode()}
              className="h-7 text-[11px]"
            >
              {pairBusy ? "Generating..." : "Generate Device Pair Code"}
            </Button>
          </div>

          {generatedPair && (
            <div className="flex flex-col gap-1 rounded border border-emerald-500/30 bg-emerald-500/10 p-2 text-[11px]">
              <div className="flex items-center justify-between gap-2">
                <span className="font-medium text-foreground">
                  Paste in Phantom Desktop (expires{" "}
                  {formatTimestamp(generatedPair.expiresAt)})
                </span>
                <Button
                  type="button"
                  size="sm"
                  variant="ghost"
                  className="h-6 px-2 text-[10.5px]"
                  onClick={() => {
                    void navigator.clipboard
                      ?.writeText(generatedPair.pairString)
                      .then(() => setPairCopied(true));
                  }}
                >
                  {pairCopied ? "Copied" : "Copy"}
                </Button>
              </div>
              <code className="break-all font-mono text-[10.5px] text-foreground">
                {generatedPair.pairString}
              </code>
            </div>
          )}

          {devices.length === 0 ? (
            <p className="rounded border border-dashed border-border/60 px-3 py-3 text-center text-[11px] text-muted-foreground">
              No paired devices yet.
            </p>
          ) : (
            <ul className="flex flex-col gap-1.5">
              {devices.map((dev) => {
                const isCurrent = dev.id === currentDeviceId;
                return (
                  <li
                    key={dev.id}
                    className="flex items-center justify-between gap-2 rounded-md border border-border/60 bg-background/60 px-2.5 py-2"
                  >
                    <div className="flex min-w-0 flex-col">
                      <div className="flex items-center gap-1.5">
                        <span className="truncate font-medium text-foreground">
                          {dev.deviceName}
                        </span>
                        {isCurrent && (
                          <span className="rounded bg-primary/15 px-1.5 py-0.5 text-[10px] text-primary">
                            This device
                          </span>
                        )}
                      </div>
                      <span className="text-[10.5px] text-muted-foreground">
                        Last seen: {formatTimestamp(dev.lastSeenAt)} | Created:{" "}
                        {formatTimestamp(dev.createdAt)}
                      </span>
                    </div>
                    <Button
                      type="button"
                      size="sm"
                      variant="ghost"
                      onClick={() => void handleRevokeDevice(dev.id)}
                      className="h-7 shrink-0 px-2 text-[11px] text-destructive hover:bg-destructive/10 hover:text-destructive"
                    >
                      Revoke
                    </Button>
                  </li>
                );
              })}
            </ul>
          )}
        </section>

        {/* Admin: Team Members & Invites */}
        {isAdmin && (
          <>
            <section className="flex flex-col gap-2 border-t border-border/50 pt-3">
              <div className="flex flex-wrap items-center justify-between gap-2">
                <div className="flex flex-col">
                  <span className="text-xs font-medium text-foreground">
                    Team Members (Admin)
                  </span>
                  <span className="text-[11px] text-muted-foreground">
                    Create accounts directly or manage roles. Members sign in at{" "}
                    <code className="font-mono">/login</code> or in Phantom
                    Desktop.
                  </span>
                </div>
                <Button
                  type="button"
                  size="sm"
                  variant="outline"
                  onClick={() => setAddMemberOpen((v) => !v)}
                  className="h-7 text-[11px]"
                >
                  {addMemberOpen ? "Cancel" : "+ Add Member"}
                </Button>
              </div>

              {createdMemberHint && (
                <p className="rounded border border-emerald-500/30 bg-emerald-500/10 px-2.5 py-1.5 text-[11px] text-emerald-500">
                  {createdMemberHint}
                </p>
              )}

              {addMemberOpen && (
                <form
                  onSubmit={(e) => void handleCreateMember(e)}
                  className="flex flex-col gap-2 rounded-md border border-border/60 bg-background/70 p-2.5"
                >
                  <div className="grid grid-cols-1 gap-2 sm:grid-cols-2">
                    <Input
                      value={newUsername}
                      onChange={(e) => setNewUsername(e.target.value)}
                      placeholder="Username (e.g. alice)"
                      spellCheck={false}
                      autoCapitalize="off"
                      className="h-7 text-[11.5px]"
                    />
                    <Input
                      value={newDisplayName}
                      onChange={(e) => setNewDisplayName(e.target.value)}
                      placeholder="Display name (optional)"
                      className="h-7 text-[11.5px]"
                    />
                  </div>
                  <div className="flex flex-wrap items-center gap-2">
                    <Input
                      type="password"
                      value={newPassword}
                      onChange={(e) => setNewPassword(e.target.value)}
                      placeholder="Initial password (min 6 chars)"
                      className="h-7 min-w-40 flex-1 text-[11.5px]"
                    />
                    <Select
                      value={newRole}
                      onValueChange={(v) => setNewRole(v as HubUserRole)}
                    >
                      <SelectTrigger className="h-7 w-28 text-[11px]">
                        <SelectValue />
                      </SelectTrigger>
                      <SelectContent>
                        {ROLES.map((r) => (
                          <SelectItem key={r} value={r} className="text-[11px]">
                            {r}
                          </SelectItem>
                        ))}
                      </SelectContent>
                    </Select>
                    <Button
                      type="submit"
                      size="sm"
                      disabled={
                        addMemberBusy ||
                        !newUsername.trim() ||
                        newPassword.length < 6
                      }
                      className="h-7 text-[11px]"
                    >
                      {addMemberBusy ? "Creating..." : "Create Account"}
                    </Button>
                  </div>
                </form>
              )}

              {users.length === 0 ? (
                <p className="text-[11px] text-muted-foreground">
                  No users found.
                </p>
              ) : (
                <ul className="flex flex-col gap-1.5">
                  {users.map((user) => (
                    <li
                      key={user.id}
                      className="flex flex-wrap items-center justify-between gap-2 rounded-md border border-border/60 bg-background/60 px-2.5 py-2"
                    >
                      <div className="flex min-w-0 flex-col">
                        <div className="flex items-center gap-1.5">
                          <span className="font-mono text-xs font-medium text-foreground">
                            {user.username}
                          </span>
                          {user.displayName &&
                            user.displayName !== user.username && (
                              <span className="text-[11px] text-muted-foreground">
                                ({user.displayName})
                              </span>
                            )}
                          {user.disabled && (
                            <span className="rounded bg-destructive/15 px-1.5 py-0.5 text-[10px] text-destructive">
                              Disabled
                            </span>
                          )}
                        </div>
                        <span className="text-[10.5px] text-muted-foreground">
                          Joined {formatTimestamp(user.createdAt)}
                        </span>
                      </div>
                      <div className="flex items-center gap-1.5">
                        <Select
                          value={user.role}
                          onValueChange={(nextRole) =>
                            void handleUpdateUser(user.id, {
                              role: nextRole as HubUserRole,
                            })
                          }
                        >
                          <SelectTrigger className="h-7 w-28 text-[11px]">
                            <SelectValue />
                          </SelectTrigger>
                          <SelectContent>
                            {ROLES.map((r) => (
                              <SelectItem
                                key={r}
                                value={r}
                                className="text-[11px]"
                              >
                                {r}
                              </SelectItem>
                            ))}
                          </SelectContent>
                        </Select>
                        <Button
                          type="button"
                          size="sm"
                          variant="outline"
                          onClick={() =>
                            void handleUpdateUser(user.id, {
                              disabled: !user.disabled,
                            })
                          }
                          className={cn(
                            "h-7 px-2 text-[11px]",
                            user.disabled
                              ? "text-emerald-500"
                              : "text-destructive",
                          )}
                        >
                          {user.disabled ? "Enable" : "Disable"}
                        </Button>
                      </div>
                    </li>
                  ))}
                </ul>
              )}
            </section>

            <section className="flex flex-col gap-2 border-t border-border/50 pt-3">
              <div className="flex flex-wrap items-center justify-between gap-2">
                <div className="flex flex-col">
                  <span className="text-xs font-medium text-foreground">
                    Member Invite Links
                  </span>
                  <span className="text-[11px] text-muted-foreground">
                    Or send a one-time link so teammates choose their own
                    username and password.
                  </span>
                </div>
                <div className="flex items-center gap-1.5">
                  <Select
                    value={inviteRole}
                    onValueChange={(v) => setInviteRole(v as HubUserRole)}
                  >
                    <SelectTrigger className="h-7 w-28 text-[11px]">
                      <SelectValue />
                    </SelectTrigger>
                    <SelectContent>
                      {ROLES.map((r) => (
                        <SelectItem key={r} value={r} className="text-[11px]">
                          {r}
                        </SelectItem>
                      ))}
                    </SelectContent>
                  </Select>
                  <Button
                    type="button"
                    size="sm"
                    disabled={inviteBusy}
                    onClick={() => void handleCreateInvite()}
                    className="h-7 text-[11px]"
                  >
                    {inviteBusy ? "Creating..." : "Create Invite Link"}
                  </Button>
                </div>
              </div>

              {createdInviteUrl && (
                <div className="flex flex-col gap-1 rounded border border-emerald-500/30 bg-emerald-500/10 p-2 text-[11px]">
                  <div className="flex items-center justify-between gap-2">
                    <span className="font-medium text-foreground">
                      Invite URL ({inviteRole})
                    </span>
                    <Button
                      type="button"
                      size="sm"
                      variant="ghost"
                      className="h-6 px-2 text-[10.5px]"
                      onClick={() => {
                        void navigator.clipboard
                          ?.writeText(createdInviteUrl)
                          .then(() => setInviteCopied(true));
                      }}
                    >
                      {inviteCopied ? "Copied" : "Copy URL"}
                    </Button>
                  </div>
                  <code className="break-all font-mono text-[10.5px] text-foreground">
                    {createdInviteUrl}
                  </code>
                </div>
              )}

              {invites.length > 0 && (
                <ul className="flex flex-col gap-1">
                  {invites.map((inv, idx) => (
                    <li
                      key={inv.id ?? inv.code ?? idx}
                      className="flex items-center justify-between gap-2 rounded border border-border/50 bg-background/40 px-2.5 py-1.5 text-[11px]"
                    >
                      <span className="text-muted-foreground">
                        Role:{" "}
                        <strong className="font-medium text-foreground">
                          {inv.role}
                        </strong>{" "}
                        | Expires {formatTimestamp(inv.expiresAt)}
                      </span>
                      <span className="text-[10.5px] text-muted-foreground">
                        {inv.usedBy ? `Used by ${inv.usedBy}` : "Active"}
                      </span>
                    </li>
                  ))}
                </ul>
              )}
            </section>
          </>
        )}
      </div>
    </div>
  );
}
