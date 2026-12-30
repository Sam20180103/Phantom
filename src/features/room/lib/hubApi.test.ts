import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const { invokeMock, isTauriMock, getRoomTokenMock } = vi.hoisted(() => ({
  invokeMock: vi.fn(),
  isTauriMock: vi.fn(() => true),
  getRoomTokenMock: vi.fn(async () => "device-token-123456"),
}));

vi.mock("@tauri-apps/api/core", () => ({
  invoke: invokeMock,
  isTauri: isTauriMock,
}));

vi.mock("@/features/room/lib/credential", () => ({
  getRoomToken: getRoomTokenMock,
}));

import {
  createInvite,
  fetchHubCaPem,
  hubApiFetch,
  updateUser,
} from "@/features/room/lib/hubApi";

describe("hubApiFetch desktop routing via room_http_request", () => {
  beforeEach(() => {
    invokeMock.mockReset();
    isTauriMock.mockReturnValue(true);
    getRoomTokenMock.mockResolvedValue("device-token-123456");
  });

  afterEach(() => {
    isTauriMock.mockReturnValue(false);
    vi.unstubAllGlobals();
  });

  it("routes desktop Hub API calls through Tauri room_http_request with Bearer auth", async () => {
    invokeMock.mockResolvedValueOnce({
      status: 200,
      body: JSON.stringify({ authenticated: true, username: "sam", role: "admin" }),
    });

    const me = await hubApiFetch<{ authenticated: boolean; username: string }>(
      "/api/auth/me",
      { baseUrl: "https://100.64.0.16:8099" },
    );

    expect(me).toEqual({ authenticated: true, username: "sam", role: "admin" });
    expect(invokeMock).toHaveBeenCalledWith("room_http_request", {
      url: "https://100.64.0.16:8099/api/auth/me",
      method: "GET",
      headers: {
        Accept: "application/json",
        Authorization: "Bearer device-token-123456",
      },
      body: null,
    });
  });

  it("surfaces structured HTTP errors from room_http_request", async () => {
    invokeMock.mockResolvedValueOnce({
      status: 403,
      body: JSON.stringify({ error: "admin required" }),
    });

    await expect(
      hubApiFetch("/api/users", { baseUrl: "https://100.64.0.16:8099" }),
    ).rejects.toThrow("admin required (HTTP 403)");
  });

  it("summarizes HTML 404 fallback pages instead of dumping raw markup", async () => {
    invokeMock.mockResolvedValueOnce({
      status: 404,
      body: "<!doctype html><html lang=\"en\"><head><title>Phantom</title></head><body></body></html>",
    });

    await expect(
      hubApiFetch("/api/room/devices", { baseUrl: "https://100.64.0.16:8099" }),
    ).rejects.toThrow(
      "Endpoint not available on this Hub. Restart or upgrade phantom-server. (HTTP 404)",
    );
  });

  it("fetches CA PEM on desktop from saved trusted CA first, falling back to room_http_request", async () => {
    invokeMock.mockResolvedValueOnce("-----BEGIN CERTIFICATE-----\nSAVED\n-----END CERTIFICATE-----");
    const saved = await fetchHubCaPem("https://100.64.0.16:8099");
    expect(saved).toContain("SAVED");
    expect(invokeMock).toHaveBeenCalledWith("room_load_trusted_ca", {
      url: "https://100.64.0.16:8099",
    });

    invokeMock.mockReset();
    invokeMock.mockResolvedValueOnce(null);
    invokeMock.mockResolvedValueOnce({
      status: 200,
      body: "-----BEGIN CERTIFICATE-----\nREMOTE\n-----END CERTIFICATE-----",
    });
    const remote = await fetchHubCaPem("https://100.64.0.16:8099");
    expect(remote).toContain("REMOTE");
    expect(invokeMock).toHaveBeenNthCalledWith(2, "room_http_request", {
      url: "https://100.64.0.16:8099/api/room/ca.pem",
      method: "GET",
      headers: null,
      body: null,
    });
  });

  it("unwraps { user } returned by PATCH /api/users/:id", async () => {
    invokeMock.mockResolvedValueOnce({
      status: 200,
      body: JSON.stringify({
        user: {
          id: "u2",
          username: "alice",
          displayName: "Alice",
          role: "room-only",
          disabled: true,
          createdAt: 1700000000,
        },
      }),
    });

    const updated = await updateUser(
      "u2",
      { role: "room-only", disabled: true },
      "https://100.64.0.16:8099",
    );
    expect(updated).toEqual({
      id: "u2",
      username: "alice",
      displayName: "Alice",
      role: "room-only",
      disabled: true,
      createdAt: 1700000000,
    });
  });

  it("unwraps and merges { invite, code, inviteUrl } returned by POST /api/invites", async () => {
    invokeMock.mockResolvedValueOnce({
      status: 201,
      body: JSON.stringify({
        invite: {
          id: "inv-1",
          role: "room-only",
          createdBy: "sam",
          expiresAt: 1700086400,
          usedBy: null,
          usedAt: null,
        },
        code: "INVITE-CODE-123",
        inviteUrl: "https://100.64.0.16:8099/invite/INVITE-CODE-123",
      }),
    });

    const created = await createInvite("room-only", "https://100.64.0.16:8099");
    expect(created).toEqual({
      id: "inv-1",
      role: "room-only",
      createdBy: "sam",
      expiresAt: 1700086400,
      usedBy: null,
      usedAt: null,
      code: "INVITE-CODE-123",
      inviteUrl: "https://100.64.0.16:8099/invite/INVITE-CODE-123",
    });
  });
});
