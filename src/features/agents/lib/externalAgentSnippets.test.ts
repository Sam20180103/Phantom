import { describe, expect, it } from "vitest";
import {
  buildCaDownloadUrl,
  buildCurlSnippet,
  buildMcpConfigSnippet,
  buildToolMcpSnippet,
  formatTimestamp,
} from "@/features/agents/lib/externalAgentSnippets";

describe("externalAgentSnippets", () => {
  it("builds valid MCP JSON config with bearer authorization", () => {
    const raw = buildMcpConfigSnippet({
      mcpUrl: "https://100.64.0.16:8099/mcp/room",
      token: "agent-secret-token-1234",
    });
    const parsed = JSON.parse(raw) as {
      mcpServers: {
        "phantom-room": { url: string; headers: { Authorization: string } };
      };
    };
    expect(parsed.mcpServers["phantom-room"].url).toBe(
      "https://100.64.0.16:8099/mcp/room",
    );
    expect(parsed.mcpServers["phantom-room"].headers.Authorization).toBe(
      "Bearer agent-secret-token-1234",
    );
  });

  it("includes --cacert when hasCa is true and omits it when false", () => {
    const withCa = buildCurlSnippet({
      postUrl: "https://100.64.0.16:8099/room/post",
      token: "tok-1",
      hasCa: true,
    });
    expect(withCa).toContain("--cacert ca.pem");
    expect(withCa).toContain("Authorization: Bearer tok-1");

    const withoutCa = buildCurlSnippet({
      postUrl: "https://hub.example.com/room/post",
      token: "tok-2",
      hasCa: false,
    });
    expect(withoutCa).not.toContain("--cacert");
    expect(withoutCa).toContain("https://hub.example.com/room/post");
  });

  it("builds ca.pem download URLs cleanly", () => {
    expect(buildCaDownloadUrl("https://100.64.0.16:8099/")).toBe(
      "https://100.64.0.16:8099/api/room/ca.pem",
    );
    expect(buildCaDownloadUrl(null)).toBe("/api/room/ca.pem");
  });

  it("formats missing and present timestamps safely", () => {
    expect(formatTimestamp(null)).toBe("Never");
    expect(formatTimestamp(undefined)).toBe("Never");
    expect(formatTimestamp("2026-12-27T12:00:00Z")).not.toBe("Never");
    expect(formatTimestamp(1700000000)).not.toBe("Never");
  });

  it("builds tool-specific MCP snippets for Claude, Codex, Gemini, and OpenCode", () => {
    const claude = buildToolMcpSnippet("claude", {
      mcpUrl: "https://hub:8099/mcp/room",
      token: "tok-c",
    });
    expect(claude.targetPath).toBe("~/.claude.json");
    expect(claude.cliCommand).toContain("claude mcp add --transport http");
    expect(JSON.parse(claude.code).mcpServers["phantom-room"].type).toBe("http");

    const codex = buildToolMcpSnippet("codex", {
      mcpUrl: "https://hub:8099/mcp/room",
      token: "tok-x",
    });
    expect(codex.targetPath).toBe("~/.codex/config.toml");
    expect(codex.code).toContain('[mcp_servers."phantom-room"]');
    expect(codex.code).toContain('Authorization = "Bearer tok-x"');

    const gemini = buildToolMcpSnippet("gemini", {
      mcpUrl: "https://hub:8099/mcp/room",
      token: "tok-g",
    });
    expect(JSON.parse(gemini.code).mcpServers["phantom-room"].httpUrl).toBe(
      "https://hub:8099/mcp/room",
    );

    const opencode = buildToolMcpSnippet("opencode", {
      mcpUrl: "https://hub:8099/mcp/room",
      token: "tok-o",
    });
    expect(JSON.parse(opencode.code).mcp["phantom-room"].type).toBe("remote");
  });
});
