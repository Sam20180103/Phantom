import { invoke, isTauri } from "@tauri-apps/api/core";
import { hubApiFetch } from "@/features/room/lib/hubApi";

export type ExternalAgentVisibility = "team" | "private";

export type RegisteredAgent = {
  id: string;
  owner: string;
  agentId: string;
  name: string;
  role: string;
  visibility: ExternalAgentVisibility | string;
  createdAt: string | number;
  lastSeenAt?: string | number | null;
};

export type ManagedAgentRecord = {
  name: string;
  cmd: string;
  role: string;
  cwd?: string;
  visibility: ExternalAgentVisibility;
  running: boolean;
};

export type ManagedAgentsListResponse = {
  workspace: string;
  agents: ManagedAgentRecord[];
};

export type LocalAgentInfo = {
  id: string;
  tool: string;
  label: string;
  kind: "cli" | "ide" | string;
  defaultCommand: string;
  installed: boolean;
  binaryPath?: string;
  configPath?: string;
  supportsMcp: boolean;
  supportsAutoConfig: boolean;
  supportsHooks: boolean;
};

export type InstalledMcpConfig = {
  tool: string;
  serverName: string;
  path: string;
  format: "json" | "toml" | string;
};

export type CreateRegisteredAgentRequest = {
  name: string;
  role?: string;
  visibility: ExternalAgentVisibility;
};

export type CreateRegisteredAgentResponse = {
  agent: RegisteredAgent;
  token: string;
  mcpUrl: string;
  postUrl: string;
  hasCa: boolean;
};

export type AgentRegisterCodeResponse = {
  code: string;
  expiresAt: string | number;
};

export const FALLBACK_LOCAL_AGENTS: LocalAgentInfo[] = [
  {
    id: "claude",
    tool: "claude",
    label: "Claude Code",
    kind: "cli",
    defaultCommand: "claude",
    installed: false,
    supportsMcp: true,
    supportsAutoConfig: true,
    supportsHooks: true,
  },
  {
    id: "codex",
    tool: "codex",
    label: "Codex CLI",
    kind: "cli",
    defaultCommand: "codex --no-alt-screen",
    installed: false,
    supportsMcp: true,
    supportsAutoConfig: true,
    supportsHooks: true,
  },
  {
    id: "cursor",
    tool: "cursor",
    label: "Cursor",
    kind: "ide",
    defaultCommand: "cursor",
    installed: false,
    supportsMcp: true,
    supportsAutoConfig: true,
    supportsHooks: false,
  },
  {
    id: "gemini",
    tool: "gemini",
    label: "Gemini CLI",
    kind: "cli",
    defaultCommand: "gemini",
    installed: false,
    supportsMcp: true,
    supportsAutoConfig: true,
    supportsHooks: true,
  },
  {
    id: "opencode",
    tool: "opencode",
    label: "OpenCode",
    kind: "cli",
    defaultCommand: "opencode",
    installed: false,
    supportsMcp: true,
    supportsAutoConfig: true,
    supportsHooks: false,
  },
  {
    id: "agy",
    tool: "agy",
    label: "Antigravity",
    kind: "ide",
    defaultCommand: "agy",
    installed: false,
    supportsMcp: true,
    supportsAutoConfig: true,
    supportsHooks: true,
  },
  {
    id: "pi",
    tool: "pi",
    label: "Pi",
    kind: "cli",
    defaultCommand: "pi",
    installed: false,
    supportsMcp: false,
    supportsAutoConfig: false,
    supportsHooks: true,
  },
  {
    id: "grok",
    tool: "grok",
    label: "Grok CLI",
    kind: "cli",
    defaultCommand: "grok",
    installed: false,
    supportsMcp: false,
    supportsAutoConfig: false,
    supportsHooks: false,
  },
];

export function isLocalMachineHost(): boolean {
  if (isTauri()) return true;
  if (typeof window === "undefined") return false;
  const host = window.location?.hostname?.toLowerCase() ?? "";
  return (
    host === "localhost" ||
    host === "127.0.0.1" ||
    host === "::1" ||
    host === "[::1]"
  );
}

export type LocalAgentDetectionResult = {
  agents: LocalAgentInfo[];
  error: string | null;
};

export function formatLocalDetectError(err: unknown): string {
  const raw = err instanceof Error ? err.message : String(err);
  if (/unknown command:\s*agent_detect_local/i.test(raw)) {
    return "Connected Phantom server does not support local agent detection. Rebuild and restart phantom-server to enable detection.";
  }
  return raw || "Local agent detection failed.";
}

export async function detectLocalAgentsWithStatus(): Promise<LocalAgentDetectionResult> {
  try {
    const list = await invoke<LocalAgentInfo[]>("agent_detect_local");
    if (Array.isArray(list) && list.length > 0) {
      return { agents: list, error: null };
    }
    return { agents: FALLBACK_LOCAL_AGENTS, error: null };
  } catch (err) {
    return {
      agents: FALLBACK_LOCAL_AGENTS,
      error: formatLocalDetectError(err),
    };
  }
}

export async function detectLocalAgents(): Promise<LocalAgentInfo[]> {
  const { agents } = await detectLocalAgentsWithStatus();
  return agents;
}

export async function installLocalAgentMcp(params: {
  tool: string;
  mcpUrl: string;
  token: string;
  serverName?: string;
}): Promise<InstalledMcpConfig> {
  return invoke<InstalledMcpConfig>("agent_install_mcp_config", {
    tool: params.tool,
    mcpUrl: params.mcpUrl,
    token: params.token,
    serverName: params.serverName?.trim() || null,
  });
}

export async function listManagedAgents(): Promise<ManagedAgentsListResponse> {
  return hubApiFetch<ManagedAgentsListResponse>("/api/agents/managed");
}

export async function upsertManagedAgent(payload: {
  name: string;
  cmd: string;
  role?: string;
  cwd?: string | null;
  visibility: ExternalAgentVisibility;
}): Promise<{ workspace: string; agent: ManagedAgentRecord }> {
  return hubApiFetch<{ workspace: string; agent: ManagedAgentRecord }>(
    "/api/agents/managed",
    {
      method: "POST",
      body: {
        name: payload.name.trim(),
        cmd: payload.cmd.trim(),
        role: payload.role?.trim() ?? "",
        cwd: payload.cwd?.trim() || null,
        visibility: payload.visibility,
      },
    },
  );
}

export async function deleteManagedAgent(name: string): Promise<void> {
  await hubApiFetch(`/api/agents/managed/${encodeURIComponent(name)}`, {
    method: "DELETE",
  });
}

export async function listRegisteredAgents(
  baseUrl?: string | null,
): Promise<RegisteredAgent[]> {
  const data = await hubApiFetch<
    RegisteredAgent[] | { agents?: RegisteredAgent[] }
  >("/api/agents/registered", { baseUrl });
  return Array.isArray(data) ? data : (data.agents ?? []);
}

export async function createRegisteredAgent(
  payload: CreateRegisteredAgentRequest,
  baseUrl?: string | null,
): Promise<CreateRegisteredAgentResponse> {
  return hubApiFetch<CreateRegisteredAgentResponse>("/api/agents/registered", {
    baseUrl,
    method: "POST",
    body: {
      name: payload.name.trim(),
      role: payload.role?.trim() ?? "",
      visibility: payload.visibility,
    },
  });
}

export async function revokeRegisteredAgent(
  agentId: string,
  baseUrl?: string | null,
): Promise<void> {
  await hubApiFetch(
    `/api/agents/registered/${encodeURIComponent(agentId)}`,
    {
      baseUrl,
      method: "DELETE",
    },
  );
}

export async function createAgentRegisterCode(
  payload?: Partial<CreateRegisteredAgentRequest>,
  baseUrl?: string | null,
): Promise<AgentRegisterCodeResponse> {
  return hubApiFetch<AgentRegisterCodeResponse>("/api/agents/register-code", {
    baseUrl,
    method: "POST",
    body: payload ?? {},
  });
}
