import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import {
  Select,
  SelectContent,
  SelectGroup,
  SelectItem,
  SelectLabel,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select";
import {
  createRegisteredAgent,
  detectLocalAgentsWithStatus,
  FALLBACK_LOCAL_AGENTS,
  installLocalAgentMcp,
  isLocalMachineHost,
  upsertManagedAgent,
  type CreateRegisteredAgentResponse,
  type ExternalAgentVisibility,
  type InstalledMcpConfig,
  type LocalAgentInfo,
} from "@/features/agents/lib/externalAgentApi";
import {
  buildCaDownloadUrl,
  buildCurlSnippet,
  buildToolMcpSnippet,
} from "@/features/agents/lib/externalAgentSnippets";
import { upsertAgent as upsertWorkspaceAgent } from "@/features/orchestration/lib/orchestration";
import { fetchHubCaPem } from "@/features/room/lib/hubApi";
import { cn } from "@/lib/utils";
import { isTauri } from "@tauri-apps/api/core";
import { useEffect, useId, useMemo, useState } from "react";

export type RegisterAgentMode = "managed" | "external";

type Props = {
  open: boolean;
  hubUrl?: string | null;
  /** Default mode when opened. Defaults to "managed" when managed mode is available. */
  defaultMode?: RegisterAgentMode;
  /** Whether managed agents (`.phantom/agents.yaml`) can be registered here. */
  allowManaged?: boolean;
  /** Optional workspace cwd for RPC-backed managed agent upsert (Sidebar AgentsPanel). */
  workspaceCwd?: string;
  onOpenChange: (open: boolean) => void;
  onCreated?: (res?: CreateRegisteredAgentResponse) => void;
};

const CUSTOM_TOOL_ID = "__custom__";

export function ExternalAgentDialog({
  open,
  hubUrl,
  defaultMode,
  allowManaged = !isTauri(),
  workspaceCwd,
  onOpenChange,
  onCreated,
}: Props) {
  const idPrefix = useId();
  const canUseManaged = allowManaged;
  const initialMode: RegisterAgentMode =
    defaultMode === "managed" && canUseManaged
      ? "managed"
      : defaultMode === "external"
        ? "external"
        : canUseManaged
          ? "managed"
          : "external";

  const [mode, setMode] = useState<RegisterAgentMode>(initialMode);
  const [localAgents, setLocalAgents] = useState<LocalAgentInfo[]>(
    FALLBACK_LOCAL_AGENTS,
  );
  const [detecting, setDetecting] = useState(false);
  const [detectError, setDetectError] = useState<string | null>(null);
  const [selectedTool, setSelectedTool] = useState<string>(CUSTOM_TOOL_ID);

  const [name, setName] = useState("");
  const [cmd, setCmd] = useState("");
  const [role, setRole] = useState("");
  const [agentCwd, setAgentCwd] = useState("");
  const [visibility, setVisibility] = useState<ExternalAgentVisibility>("team");

  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [created, setCreated] = useState<CreateRegisteredAgentResponse | null>(
    null,
  );
  const [copiedKey, setCopiedKey] = useState<string | null>(null);
  const [caBusy, setCaBusy] = useState(false);
  const [caError, setCaError] = useState<string | null>(null);

  const [autoCfgBusy, setAutoCfgBusy] = useState(false);
  const [autoCfgResult, setAutoCfgResult] = useState<InstalledMcpConfig | null>(
    null,
  );
  const [autoCfgError, setAutoCfgError] = useState<string | null>(null);

  const isLocalHost = useMemo(() => isLocalMachineHost(), []);

  useEffect(() => {
    if (!open) return;
    setMode(initialMode);
    let alive = true;
    setDetecting(true);
    setDetectError(null);
    void detectLocalAgentsWithStatus()
      .then(({ agents: list, error: detectErr }) => {
        if (!alive) return;
        setLocalAgents(list);
        setDetectError(detectErr);
        const firstInstalled = list.find((a) => a.installed) ?? list[0];
        if (firstInstalled) {
          setSelectedTool(firstInstalled.id);
          setName(firstInstalled.id);
          setCmd(firstInstalled.defaultCommand);
        }
      })
      .finally(() => {
        if (alive) setDetecting(false);
      });
    return () => {
      alive = false;
    };
  }, [open, initialMode]);

  const installedTools = useMemo(
    () => localAgents.filter((a) => a.installed),
    [localAgents],
  );
  const otherTools = useMemo(
    () => localAgents.filter((a) => !a.installed),
    [localAgents],
  );
  const activeToolInfo = useMemo(
    () => localAgents.find((a) => a.id === selectedTool) ?? null,
    [localAgents, selectedTool],
  );

  const handleSelectTool = (toolId: string) => {
    setSelectedTool(toolId);
    setError(null);
    if (toolId === CUSTOM_TOOL_ID) {
      setName("");
      setCmd("");
      return;
    }
    const found = localAgents.find((a) => a.id === toolId);
    if (found) {
      setName(found.id);
      setCmd(found.defaultCommand);
    }
  };

  const toolSnippet = useMemo(
    () =>
      created
        ? buildToolMcpSnippet(
            selectedTool === CUSTOM_TOOL_ID ? "custom" : selectedTool,
            {
              mcpUrl: created.mcpUrl,
              token: created.token,
            },
          )
        : null,
    [created, selectedTool],
  );

  const curlSnippet = useMemo(
    () =>
      created
        ? buildCurlSnippet({
            postUrl: created.postUrl,
            token: created.token,
            hasCa: created.hasCa,
          })
        : "",
    [created],
  );

  const caDownloadUrl = useMemo(() => buildCaDownloadUrl(hubUrl), [hubUrl]);

  const resetAndClose = () => {
    setName("");
    setCmd("");
    setRole("");
    setAgentCwd("");
    setVisibility("team");
    setError(null);
    setDetectError(null);
    setCreated(null);
    setCopiedKey(null);
    setCaError(null);
    setAutoCfgResult(null);
    setAutoCfgError(null);
    onOpenChange(false);
  };

  const handleDesktopDownloadCa = async () => {
    setCaBusy(true);
    setCaError(null);
    try {
      const pem = await fetchHubCaPem(hubUrl);
      const blob = new Blob([pem], { type: "application/x-pem-file" });
      const blobUrl = URL.createObjectURL(blob);
      const anchor = document.createElement("a");
      anchor.href = blobUrl;
      anchor.download = "ca.pem";
      document.body.appendChild(anchor);
      anchor.click();
      anchor.remove();
      setTimeout(() => URL.revokeObjectURL(blobUrl), 1000);
    } catch (e) {
      setCaError(e instanceof Error ? e.message : String(e));
    } finally {
      setCaBusy(false);
    }
  };

  const copyText = async (key: string, value: string) => {
    try {
      await navigator.clipboard.writeText(value);
      setCopiedKey(key);
      setTimeout(() => {
        setCopiedKey((current) => (current === key ? null : current));
      }, 2000);
    } catch {
      // Clipboard may be unavailable in restricted contexts.
    }
  };

  const handleAutoConfigure = async () => {
    if (!created || !activeToolInfo?.supportsAutoConfig) return;
    setAutoCfgBusy(true);
    setAutoCfgError(null);
    try {
      const res = await installLocalAgentMcp({
        tool: activeToolInfo.tool,
        mcpUrl: created.mcpUrl,
        token: created.token,
      });
      setAutoCfgResult(res);
    } catch (e) {
      setAutoCfgError(e instanceof Error ? e.message : String(e));
    } finally {
      setAutoCfgBusy(false);
    }
  };

  const handleSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!name.trim()) {
      setError("Enter a name for the agent (for example claude or codex).");
      return;
    }
    if (mode === "managed" && !cmd.trim()) {
      setError("Enter a start command for this managed agent.");
      return;
    }
    setBusy(true);
    setError(null);
    try {
      if (mode === "managed") {
        if (workspaceCwd !== undefined) {
          await upsertWorkspaceAgent(workspaceCwd, {
            name: name.trim(),
            cmd: cmd.trim(),
            role: role.trim(),
            agentCwd: agentCwd.trim() || null,
            visibility,
          });
        } else {
          await upsertManagedAgent({
            name: name.trim(),
            cmd: cmd.trim(),
            role: role.trim(),
            cwd: agentCwd.trim() || null,
            visibility,
          });
        }
        onCreated?.();
        resetAndClose();
        return;
      }

      const res = await createRegisteredAgent(
        {
          name: name.trim(),
          role: role.trim(),
          visibility,
        },
        hubUrl,
      );
      setCreated(res);
      onCreated?.(res);
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    } finally {
      setBusy(false);
    }
  };

  const canAutoConfigureHere = Boolean(
    created && activeToolInfo?.supportsAutoConfig && isLocalHost,
  );

  return (
    <Dialog
      open={open}
      onOpenChange={(next) => {
        if (!next) resetAndClose();
        else onOpenChange(true);
      }}
    >
      <DialogContent className="max-w-xl">
        <DialogHeader>
          <DialogTitle className="text-[14px]">
            {created ? "External Agent Registered" : "Register Agent"}
          </DialogTitle>
        </DialogHeader>

        {!created ? (
          <form
            onSubmit={(e) => void handleSubmit(e)}
            className="flex flex-col gap-3 text-xs"
          >
            {canUseManaged && (
              <div className="grid grid-cols-2 gap-1 rounded-md border border-border/60 bg-muted/30 p-0.5">
                <button
                  type="button"
                  onClick={() => {
                    setMode("managed");
                    setError(null);
                  }}
                  className={cn(
                    "rounded px-2 py-1.5 text-[11px] font-medium transition-colors",
                    mode === "managed"
                      ? "bg-background text-foreground shadow-xs"
                      : "text-muted-foreground hover:text-foreground",
                  )}
                >
                  Managed (Local Terminal)
                </button>
                <button
                  type="button"
                  onClick={() => {
                    setMode("external");
                    setError(null);
                  }}
                  className={cn(
                    "rounded px-2 py-1.5 text-[11px] font-medium transition-colors",
                    mode === "external"
                      ? "bg-background text-foreground shadow-xs"
                      : "text-muted-foreground hover:text-foreground",
                  )}
                >
                  External (MCP / HTTP)
                </button>
              </div>
            )}

            <p className="text-muted-foreground">
              {mode === "managed"
                ? "Runs inside this server's terminal (saved to .phantom/agents.yaml). Receives an ephemeral Room token automatically and responds to @mentions."
                : "Registers an external CLI or IDE agent directly on the Hub with a revocable Agent Token for MCP or HTTP."}
            </p>

            <div className="flex flex-col gap-1">
              <label
                htmlFor={`${idPrefix}-local-agent`}
                className="text-[11px] font-medium text-muted-foreground"
              >
                {detecting
                  ? "Scanning agents on this machine..."
                  : "Select local agent"}
              </label>
              <Select value={selectedTool} onValueChange={handleSelectTool}>
                <SelectTrigger
                  id={`${idPrefix}-local-agent`}
                  className="h-8 w-full rounded-md text-xs"
                >
                  <SelectValue placeholder="Choose an agent" />
                </SelectTrigger>
                <SelectContent>
                  {installedTools.length > 0 && (
                    <SelectGroup>
                      <SelectLabel>
                        {isLocalHost
                          ? "Detected on this machine"
                          : "Detected on server host"}
                      </SelectLabel>
                      {installedTools.map((agent) => (
                        <SelectItem
                          key={agent.id}
                          value={agent.id}
                          className="text-xs"
                        >
                          <span className="inline-block h-1.5 w-1.5 rounded-full bg-emerald-500" />
                          <span>{agent.label}</span>
                          <span className="text-[10.5px] text-muted-foreground">
                            ({agent.kind})
                          </span>
                        </SelectItem>
                      ))}
                    </SelectGroup>
                  )}
                  {otherTools.length > 0 && (
                    <SelectGroup>
                      <SelectLabel>Other supported agents</SelectLabel>
                      {otherTools.map((agent) => (
                        <SelectItem
                          key={agent.id}
                          value={agent.id}
                          className="text-xs"
                        >
                          <span>{agent.label}</span>
                          <span className="text-[10.5px] text-muted-foreground">
                            (not detected)
                          </span>
                        </SelectItem>
                      ))}
                    </SelectGroup>
                  )}
                  <SelectGroup>
                    <SelectLabel>Custom</SelectLabel>
                    <SelectItem value={CUSTOM_TOOL_ID} className="text-xs">
                      Custom agent...
                    </SelectItem>
                  </SelectGroup>
                </SelectContent>
              </Select>
              {activeToolInfo?.binaryPath && (
                <span className="truncate font-mono text-[10px] text-muted-foreground">
                  Path: {activeToolInfo.binaryPath}
                </span>
              )}
              {detectError && (
                <p className="rounded border border-amber-500/40 bg-amber-500/10 px-2 py-1 text-[10.5px] text-foreground">
                  {detectError}
                </p>
              )}
            </div>

            <div className="grid grid-cols-1 gap-2.5 sm:grid-cols-2">
              <div className="flex flex-col gap-1">
                <label
                  htmlFor={`${idPrefix}-name`}
                  className="text-[11px] font-medium text-muted-foreground"
                >
                  Agent Name
                </label>
                <Input
                  id={`${idPrefix}-name`}
                  value={name}
                  onChange={(e) => setName(e.target.value)}
                  placeholder="e.g. claude, claude-backend"
                  spellCheck={false}
                  className="h-8 text-xs"
                />
              </div>
              <div className="flex flex-col gap-1">
                <label
                  htmlFor={`${idPrefix}-role`}
                  className="text-[11px] font-medium text-muted-foreground"
                >
                  Role (optional)
                </label>
                <Input
                  id={`${idPrefix}-role`}
                  value={role}
                  onChange={(e) => setRole(e.target.value)}
                  placeholder="e.g. Backend, Reviewer"
                  className="h-8 text-xs"
                />
              </div>
            </div>

            {mode === "managed" && (
              <div className="grid grid-cols-1 gap-2.5 sm:grid-cols-2">
                <div className="flex flex-col gap-1">
                  <label
                    htmlFor={`${idPrefix}-cmd`}
                    className="text-[11px] font-medium text-muted-foreground"
                  >
                    Start Command
                  </label>
                  <Input
                    id={`${idPrefix}-cmd`}
                    value={cmd}
                    onChange={(e) => setCmd(e.target.value)}
                    placeholder="e.g. claude, codex --no-alt-screen"
                    spellCheck={false}
                    className="h-8 font-mono text-xs"
                  />
                </div>
                <div className="flex flex-col gap-1">
                  <label
                    htmlFor={`${idPrefix}-cwd`}
                    className="text-[11px] font-medium text-muted-foreground"
                  >
                    Workspace Directory (optional)
                  </label>
                  <Input
                    id={`${idPrefix}-cwd`}
                    value={agentCwd}
                    onChange={(e) => setAgentCwd(e.target.value)}
                    placeholder=". (workspace root)"
                    spellCheck={false}
                    className="h-8 font-mono text-xs"
                  />
                </div>
              </div>
            )}

            <div className="flex flex-col gap-1">
              <span className="text-[11px] font-medium text-muted-foreground">
                Visibility
              </span>
              <Select
                value={visibility}
                onValueChange={(v) => setVisibility(v as ExternalAgentVisibility)}
              >
                <SelectTrigger className="h-8 w-full rounded-md text-xs">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  <SelectItem value="team" className="text-xs">
                    Team (visible to all teammates in Room)
                  </SelectItem>
                  <SelectItem value="private" className="text-xs">
                    Private (only visible to you and admins)
                  </SelectItem>
                </SelectContent>
              </Select>
            </div>

            {error && (
              <p className="rounded border border-destructive/40 bg-destructive/10 px-2.5 py-1.5 text-[11px] text-destructive">
                {error}
              </p>
            )}

            <DialogFooter>
              <Button
                type="button"
                variant="ghost"
                size="sm"
                onClick={resetAndClose}
              >
                Cancel
              </Button>
              <Button
                type="submit"
                size="sm"
                disabled={
                  busy || !name.trim() || (mode === "managed" && !cmd.trim())
                }
              >
                {busy
                  ? "Saving..."
                  : mode === "managed"
                    ? "Save Managed Agent"
                    : "Register External Agent"}
              </Button>
            </DialogFooter>
          </form>
        ) : (
          <div className="flex max-h-[calc(100vh-14rem)] flex-col gap-3 overflow-y-auto pr-1 text-xs">
            <div className="rounded-md border border-amber-500/40 bg-amber-500/10 px-3 py-2 text-[11px] text-foreground">
              Save or apply this Agent Token now. It is shown only once. Agent
              identity:{" "}
              <strong className="font-mono">{created.agent.agentId}</strong>
            </div>

            {canAutoConfigureHere && activeToolInfo && (
              <div className="flex flex-col gap-2 rounded-lg border border-emerald-500/35 bg-emerald-500/10 p-3">
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <div className="min-w-0">
                    <div className="font-medium text-foreground">
                      One-click setup for {activeToolInfo.label}
                    </div>
                    <div className="truncate font-mono text-[10.5px] text-muted-foreground">
                      Writes MCP config to{" "}
                      {activeToolInfo.configPath || toolSnippet?.targetPath}
                    </div>
                  </div>
                  <Button
                    type="button"
                    size="sm"
                    disabled={autoCfgBusy || Boolean(autoCfgResult)}
                    onClick={() => void handleAutoConfigure()}
                    className="h-7 shrink-0 text-[11px]"
                  >
                    {autoCfgBusy
                      ? "Writing..."
                      : autoCfgResult
                        ? "Configured"
                        : `Auto-configure ${activeToolInfo.label}`}
                  </Button>
                </div>
                {autoCfgResult && (
                  <p className="text-[11px] text-emerald-500">
                    Saved MCP server{" "}
                    <code className="font-mono">{autoCfgResult.serverName}</code>{" "}
                    to <code className="font-mono">{autoCfgResult.path}</code>.
                    Restart {activeToolInfo.label} to pick up the new Room tools.
                  </p>
                )}
                {autoCfgError && (
                  <p className="text-[11px] text-destructive">{autoCfgError}</p>
                )}
              </div>
            )}

            {!isLocalHost && activeToolInfo?.supportsAutoConfig && (
              <p className="rounded border border-border/60 bg-muted/20 px-2.5 py-1.5 text-[11px] text-muted-foreground">
                You are accessing a remote Hub in the browser. Copy the{" "}
                {activeToolInfo.label} config below to your local machine (or
                use Phantom Desktop for one-click local auto-configuration).
              </p>
            )}

            <div className="flex flex-col gap-1">
              <div className="flex items-center justify-between">
                <span className="text-[11px] font-medium text-muted-foreground">
                  Agent Token
                </span>
                <Button
                  type="button"
                  size="sm"
                  variant="outline"
                  className="h-6 px-2 text-[10.5px]"
                  onClick={() => void copyText("token", created.token)}
                >
                  {copiedKey === "token" ? "Copied" : "Copy token"}
                </Button>
              </div>
              <code className="break-all rounded border border-border/60 bg-muted/40 p-2 font-mono text-[11px]">
                {created.token}
              </code>
            </div>

            {toolSnippet?.cliCommand && (
              <div className="flex flex-col gap-1">
                <div className="flex items-center justify-between">
                  <span className="text-[11px] font-medium text-muted-foreground">
                    1. CLI Command ({activeToolInfo?.label})
                  </span>
                  <Button
                    type="button"
                    size="sm"
                    variant="outline"
                    className="h-6 px-2 text-[10.5px]"
                    onClick={() =>
                      void copyText("cli", toolSnippet.cliCommand ?? "")
                    }
                  >
                    {copiedKey === "cli" ? "Copied" : "Copy command"}
                  </Button>
                </div>
                <pre className="overflow-x-auto rounded border border-border/60 bg-muted/40 p-2.5 font-mono text-[10.5px] leading-relaxed">
                  {toolSnippet.cliCommand}
                </pre>
              </div>
            )}

            {toolSnippet && (
              <div className="flex flex-col gap-1">
                <div className="flex items-center justify-between">
                  <span className="text-[11px] font-medium text-muted-foreground">
                    {toolSnippet.cliCommand ? "2." : "1."} {toolSnippet.title}
                    {toolSnippet.targetPath
                      ? ` (${toolSnippet.targetPath})`
                      : ""}
                  </span>
                  <Button
                    type="button"
                    size="sm"
                    variant="outline"
                    className="h-6 px-2 text-[10.5px]"
                    onClick={() => void copyText("mcp", toolSnippet.code)}
                  >
                    {copiedKey === "mcp" ? "Copied" : "Copy config"}
                  </Button>
                </div>
                <pre className="overflow-x-auto rounded border border-border/60 bg-muted/40 p-2.5 font-mono text-[10.5px] leading-relaxed">
                  {toolSnippet.code}
                </pre>
              </div>
            )}

            <div className="flex flex-col gap-1">
              <div className="flex flex-wrap items-center justify-between gap-1.5">
                <span className="text-[11px] font-medium text-muted-foreground">
                  {toolSnippet?.cliCommand ? "3." : "2."} Pure HTTP curl Snippet
                </span>
                <div className="flex items-center gap-1.5">
                  {created.hasCa &&
                    (isTauri() ? (
                      <Button
                        type="button"
                        size="sm"
                        variant="outline"
                        disabled={caBusy}
                        onClick={() => void handleDesktopDownloadCa()}
                        className="h-6 px-2 text-[10.5px]"
                      >
                        {caBusy ? "Fetching..." : "Download ca.pem"}
                      </Button>
                    ) : (
                      <a
                        href={caDownloadUrl}
                        download="ca.pem"
                        className="inline-flex h-6 items-center rounded-md border border-border bg-background px-2 text-[10.5px] font-medium hover:bg-accent"
                      >
                        Download ca.pem
                      </a>
                    ))}
                  <Button
                    type="button"
                    size="sm"
                    variant="outline"
                    className="h-6 px-2 text-[10.5px]"
                    onClick={() => void copyText("curl", curlSnippet)}
                  >
                    {copiedKey === "curl" ? "Copied" : "Copy curl"}
                  </Button>
                </div>
              </div>
              {caError && (
                <p className="text-[11px] text-destructive">{caError}</p>
              )}
              <pre className="overflow-x-auto rounded border border-border/60 bg-muted/40 p-2.5 font-mono text-[10.5px] leading-relaxed">
                {curlSnippet}
              </pre>
            </div>

            <DialogFooter>
              <Button type="button" size="sm" onClick={resetAndClose}>
                Done
              </Button>
            </DialogFooter>
          </div>
        )}
      </DialogContent>
    </Dialog>
  );
}

export { ExternalAgentDialog as RegisterAgentDialog };
