export type ExternalAgentSnippetParams = {
  mcpUrl: string;
  postUrl: string;
  token: string;
  hasCa: boolean;
  caFileName?: string;
};

export type ToolMcpSnippet = {
  title: string;
  targetPath?: string;
  code: string;
  cliCommand?: string;
};

export function buildMcpConfigSnippet(params: {
  mcpUrl: string;
  token: string;
  serverName?: string;
}): string {
  const serverName = params.serverName?.trim() || "phantom-room";
  return JSON.stringify(
    {
      mcpServers: {
        [serverName]: {
          url: params.mcpUrl,
          headers: {
            Authorization: `Bearer ${params.token}`,
          },
        },
      },
    },
    null,
    2,
  );
}

export function buildToolMcpSnippet(
  tool: string,
  params: {
    mcpUrl: string;
    token: string;
    serverName?: string;
  },
): ToolMcpSnippet {
  const serverName = params.serverName?.trim() || "phantom-room";
  const auth = `Bearer ${params.token}`;
  switch (tool.trim().toLowerCase()) {
    case "claude":
      return {
        title: "Claude Code MCP Config",
        targetPath: "~/.claude.json",
        cliCommand: `claude mcp add --transport http ${serverName} ${params.mcpUrl} --header "Authorization: ${auth}"`,
        code: JSON.stringify(
          {
            mcpServers: {
              [serverName]: {
                type: "http",
                url: params.mcpUrl,
                headers: { Authorization: auth },
              },
            },
          },
          null,
          2,
        ),
      };
    case "codex": {
      const section = serverName.includes("-")
        ? `mcp_servers."${serverName}"`
        : `mcp_servers.${serverName}`;
      return {
        title: "Codex CLI MCP Config (TOML)",
        targetPath: "~/.codex/config.toml",
        code: [
          `[${section}]`,
          `url = ${JSON.stringify(params.mcpUrl)}`,
          "",
          `[${section}.http_headers]`,
          `Authorization = ${JSON.stringify(auth)}`,
        ].join("\n"),
      };
    }
    case "cursor":
      return {
        title: "Cursor MCP Config",
        targetPath: "~/.cursor/mcp.json",
        code: buildMcpConfigSnippet(params),
      };
    case "gemini":
      return {
        title: "Gemini CLI MCP Config",
        targetPath: "~/.gemini/settings.json",
        code: JSON.stringify(
          {
            mcpServers: {
              [serverName]: {
                httpUrl: params.mcpUrl,
                headers: { Authorization: auth },
              },
            },
          },
          null,
          2,
        ),
      };
    case "opencode":
      return {
        title: "OpenCode MCP Config",
        targetPath: "~/.config/opencode/opencode.json",
        code: JSON.stringify(
          {
            mcp: {
              [serverName]: {
                type: "remote",
                url: params.mcpUrl,
                headers: { Authorization: auth },
              },
            },
          },
          null,
          2,
        ),
      };
    case "agy":
      return {
        title: "Antigravity MCP Config",
        targetPath: "~/.gemini/config/mcp_config.json",
        code: JSON.stringify(
          {
            mcpServers: {
              [serverName]: {
                serverUrl: params.mcpUrl,
                headers: { Authorization: auth },
              },
            },
          },
          null,
          2,
        ),
      };
    default:
      return {
        title: "Remote MCP Config",
        code: buildMcpConfigSnippet(params),
      };
  }
}

export function buildCurlSnippet(params: {
  postUrl: string;
  token: string;
  hasCa: boolean;
  caFileName?: string;
}): string {
  const caFlag = params.hasCa
    ? ` \\\n  --cacert ${params.caFileName || "ca.pem"}`
    : "";
  return [
    `curl -X POST ${params.postUrl}${caFlag} \\`,
    `  -H "Authorization: Bearer ${params.token}" \\`,
    `  -H "Content-Type: application/json" \\`,
    `  -d '{"text":"Hello from external agent"}'`,
  ].join("\n");
}

export function buildCaDownloadUrl(baseUrl?: string | null): string {
  const trimmed = baseUrl?.trim().replace(/\/+$/, "") ?? "";
  return trimmed ? `${trimmed}/api/room/ca.pem` : "/api/room/ca.pem";
}

export function formatTimestamp(value?: string | number | null): string {
  if (value === undefined || value === null || value === "") return "Never";
  const date =
    typeof value === "number"
      ? new Date(value > 1e12 ? value : value * 1000)
      : new Date(value);
  if (Number.isNaN(date.getTime())) return String(value);
  return date.toLocaleString();
}
