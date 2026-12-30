import { beforeEach, describe, expect, it, vi } from "vitest";

const invokeMock = vi.fn();

vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => invokeMock(...args),
  isTauri: () => false,
}));

import {
  detectLocalAgentsWithStatus,
  FALLBACK_LOCAL_AGENTS,
  formatLocalDetectError,
} from "@/features/agents/lib/externalAgentApi";

describe("externalAgentApi local agent detection", () => {
  beforeEach(() => {
    invokeMock.mockReset();
  });

  it("returns detected agents with no error when agent_detect_local succeeds", async () => {
    const detected = [
      {
        id: "agy",
        tool: "agy",
        label: "Antigravity",
        kind: "ide",
        defaultCommand: "agy",
        installed: true,
        binaryPath: "/Users/sam/.local/bin/agy",
        supportsMcp: true,
        supportsAutoConfig: true,
        supportsHooks: true,
      },
    ];
    invokeMock.mockResolvedValueOnce(detected);

    const res = await detectLocalAgentsWithStatus();
    expect(res).toEqual({ agents: detected, error: null });
    expect(invokeMock).toHaveBeenCalledWith("agent_detect_local");
  });

  it("surfaces a rebuild hint when connected to a server without agent_detect_local", async () => {
    invokeMock.mockRejectedValueOnce(
      new Error("unknown command: agent_detect_local"),
    );

    const res = await detectLocalAgentsWithStatus();
    expect(res.agents).toBe(FALLBACK_LOCAL_AGENTS);
    expect(res.error).toContain("Rebuild and restart phantom-server");
  });

  it("formats generic detection failures cleanly", () => {
    expect(formatLocalDetectError(new Error("socket disconnected"))).toBe(
      "socket disconnected",
    );
    expect(formatLocalDetectError("")).toBe("Local agent detection failed.");
  });
});
