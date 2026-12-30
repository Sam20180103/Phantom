import { Button } from "@/components/ui/button";
import {
  RegisterAgentDialog,
  type RegisterAgentMode,
} from "@/features/agents/components/ExternalAgentDialog";
import {
  deleteManagedAgent,
  listManagedAgents,
  listRegisteredAgents,
  revokeRegisteredAgent,
  type ManagedAgentRecord,
  type RegisteredAgent,
} from "@/features/agents/lib/externalAgentApi";
import { formatTimestamp } from "@/features/agents/lib/externalAgentSnippets";
import { useRoomStore } from "@/features/room/store/roomStore";
import { usePreferencesStore } from "@/features/settings/preferences";
import { cn } from "@/lib/utils";
import { isTauri } from "@tauri-apps/api/core";
import { useCallback, useEffect, useState } from "react";

export function ExternalAgentsCard() {
  const savedHubUrl = usePreferencesStore((s) => s.roomHubUrl);
  const storeHub = useRoomStore((s) => s.hub);
  const hub = storeHub || savedHubUrl.trim() || null;

  const [managed, setManaged] = useState<ManagedAgentRecord[]>([]);
  const [managedWorkspace, setManagedWorkspace] = useState<string | null>(null);
  const [managedSupported, setManagedSupported] = useState(!isTauri());
  const [external, setExternal] = useState<RegisteredAgent[]>([]);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [dialogOpen, setDialogOpen] = useState(false);
  const [dialogMode, setDialogMode] = useState<RegisterAgentMode>(
    isTauri() ? "external" : "managed",
  );
  const [busyKey, setBusyKey] = useState<string | null>(null);

  const canUseHub = Boolean(hub || !isTauri());

  const refresh = useCallback(async () => {
    if (!canUseHub) {
      setExternal([]);
      setManaged([]);
      return;
    }
    setLoading(true);
    setError(null);
    try {
      const externalPromise = listRegisteredAgents(hub);
      const managedPromise = !isTauri()
        ? listManagedAgents().catch(() => null)
        : Promise.resolve(null);

      const [extList, mgdRes] = await Promise.all([
        externalPromise,
        managedPromise,
      ]);
      setExternal(extList);
      if (mgdRes) {
        setManagedSupported(true);
        setManagedWorkspace(mgdRes.workspace);
        setManaged(mgdRes.agents);
      } else if (!isTauri()) {
        setManagedSupported(false);
        setManaged([]);
      }
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    } finally {
      setLoading(false);
    }
  }, [canUseHub, hub]);

  useEffect(() => {
    void refresh();
  }, [refresh]);

  const handleRevokeExternal = async (id: string) => {
    setBusyKey(`ext:${id}`);
    setError(null);
    try {
      await revokeRegisteredAgent(id, hub);
      setExternal((prev) => prev.filter((a) => a.id !== id));
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    } finally {
      setBusyKey(null);
    }
  };

  const handleRemoveManaged = async (name: string) => {
    setBusyKey(`mgd:${name}`);
    setError(null);
    try {
      await deleteManagedAgent(name);
      setManaged((prev) => prev.filter((a) => a.name !== name));
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    } finally {
      setBusyKey(null);
    }
  };

  const openDialog = (mode: RegisterAgentMode) => {
    setDialogMode(mode);
    setDialogOpen(true);
  };

  return (
    <section className="flex flex-col gap-3">
      <div className="flex items-center justify-between gap-2">
        <div className="flex flex-col">
          <span className="text-[11px] font-medium tracking-tight text-muted-foreground">
            Room Agents (Managed &amp; External)
          </span>
          <span className="text-[10.5px] text-muted-foreground">
            Register local CLI/IDE agents to run in managed terminals or connect
            externally via MCP and HTTP.
          </span>
        </div>
        <div className="flex items-center gap-1.5">
          {canUseHub && (
            <Button
              type="button"
              size="sm"
              variant="ghost"
              disabled={loading}
              onClick={() => void refresh()}
              className="h-7 px-2 text-[11px]"
            >
              {loading ? "Loading..." : "Refresh"}
            </Button>
          )}
          <Button
            type="button"
            size="sm"
            variant="outline"
            disabled={!canUseHub}
            onClick={() => openDialog(managedSupported ? "managed" : "external")}
            className="h-7 px-2 text-[11px]"
          >
            Register Agent
          </Button>
        </div>
      </div>

      {!canUseHub ? (
        <div className="rounded-lg border border-dashed border-border/60 bg-card/30 px-4 py-5 text-center text-[11px] text-muted-foreground">
          Connect to a Phantom Hub in General settings to register Room agents.
        </div>
      ) : (
        <div className="flex flex-col gap-3">
          {error && (
            <p className="rounded border border-destructive/40 bg-destructive/10 px-2.5 py-1.5 text-[11px] text-destructive">
              {error}
            </p>
          )}

          {managedSupported && (
            <div className="flex flex-col gap-1.5">
              <div className="flex items-center justify-between gap-2 text-[11px]">
                <span className="font-medium text-foreground">
                  Managed Agents
                  {managedWorkspace ? (
                    <span className="ml-1.5 font-mono text-[10px] font-normal text-muted-foreground">
                      ({managedWorkspace})
                    </span>
                  ) : null}
                </span>
                <button
                  type="button"
                  onClick={() => openDialog("managed")}
                  className="text-[10.5px] text-muted-foreground hover:text-foreground"
                >
                  + Add managed
                </button>
              </div>

              {managed.length === 0 ? (
                <div className="rounded-lg border border-dashed border-border/60 bg-card/30 px-4 py-4 text-center text-[11px] text-muted-foreground">
                  No managed agents configured in{" "}
                  <code className="font-mono">.phantom/agents.yaml</code> yet.
                </div>
              ) : (
                <ul className="flex flex-col gap-1.5">
                  {managed.map((agent) => (
                    <li
                      key={agent.name}
                      className="flex items-center justify-between gap-2 rounded-lg border border-border/60 bg-card/60 px-3 py-2"
                    >
                      <div className="flex min-w-0 flex-1 flex-col gap-0.5">
                        <div className="flex flex-wrap items-center gap-1.5">
                          <span
                            className={cn(
                              "h-1.5 w-1.5 rounded-full",
                              agent.running
                                ? "bg-emerald-500"
                                : "bg-muted-foreground/40",
                            )}
                          />
                          <span className="font-mono text-xs font-medium text-foreground">
                            {agent.name}
                          </span>
                          <span className="rounded bg-primary/10 px-1.5 py-0.5 text-[10px] text-primary">
                            managed
                          </span>
                          <span className="rounded bg-muted/60 px-1.5 py-0.5 text-[10px] text-muted-foreground">
                            {agent.visibility}
                          </span>
                          {agent.role && (
                            <span className="truncate text-[11px] text-muted-foreground">
                              {agent.role}
                            </span>
                          )}
                        </div>
                        <span className="truncate font-mono text-[10.5px] text-muted-foreground">
                          cmd: {agent.cmd}
                          {agent.cwd ? ` | cwd: ${agent.cwd}` : ""}
                        </span>
                      </div>
                      <Button
                        type="button"
                        size="sm"
                        variant="ghost"
                        disabled={busyKey === `mgd:${agent.name}`}
                        onClick={() => void handleRemoveManaged(agent.name)}
                        className="h-7 shrink-0 px-2 text-[11px] text-destructive hover:bg-destructive/10 hover:text-destructive"
                      >
                        {busyKey === `mgd:${agent.name}`
                          ? "Removing..."
                          : "Remove"}
                      </Button>
                    </li>
                  ))}
                </ul>
              )}
            </div>
          )}

          <div className="flex flex-col gap-1.5">
            <div className="flex items-center justify-between gap-2 text-[11px]">
              <span className="font-medium text-foreground">
                External Agents (MCP / HTTP)
              </span>
              <button
                type="button"
                onClick={() => openDialog("external")}
                className="text-[10.5px] text-muted-foreground hover:text-foreground"
              >
                + Add external
              </button>
            </div>

            {external.length === 0 ? (
              <div className="rounded-lg border border-dashed border-border/60 bg-card/30 px-4 py-4 text-center text-[11px] text-muted-foreground">
                No external MCP/HTTP agents registered yet.
              </div>
            ) : (
              <ul className="flex flex-col gap-1.5">
                {external.map((agent) => (
                  <li
                    key={agent.id}
                    className="flex items-center justify-between gap-2 rounded-lg border border-border/60 bg-card/60 px-3 py-2"
                  >
                    <div className="flex min-w-0 flex-1 flex-col gap-0.5">
                      <div className="flex flex-wrap items-center gap-1.5">
                        <span className="font-mono text-xs font-medium text-foreground">
                          {agent.agentId || `${agent.owner}/${agent.name}`}
                        </span>
                        <span className="rounded bg-muted/60 px-1.5 py-0.5 text-[10px] text-muted-foreground">
                          {agent.visibility}
                        </span>
                        {agent.role && (
                          <span className="truncate text-[11px] text-muted-foreground">
                            {agent.role}
                          </span>
                        )}
                      </div>
                      <span className="text-[10.5px] text-muted-foreground">
                        Owner: {agent.owner} | Last seen:{" "}
                        {formatTimestamp(agent.lastSeenAt)}
                      </span>
                    </div>
                    <Button
                      type="button"
                      size="sm"
                      variant="ghost"
                      disabled={busyKey === `ext:${agent.id}`}
                      onClick={() => void handleRevokeExternal(agent.id)}
                      className="h-7 shrink-0 px-2 text-[11px] text-destructive hover:bg-destructive/10 hover:text-destructive"
                    >
                      {busyKey === `ext:${agent.id}` ? "Revoking..." : "Revoke"}
                    </Button>
                  </li>
                ))}
              </ul>
            )}
          </div>
        </div>
      )}

      <RegisterAgentDialog
        open={dialogOpen}
        hubUrl={hub}
        defaultMode={dialogMode}
        allowManaged={managedSupported}
        onOpenChange={setDialogOpen}
        onCreated={() => void refresh()}
      />
    </section>
  );
}
