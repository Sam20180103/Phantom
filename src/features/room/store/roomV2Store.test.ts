import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { RoomV2Event } from "@/features/room/lib/roomV2";

const { isTauriMock, roomHubUrlRef } = vi.hoisted(() => ({
  isTauriMock: vi.fn(() => false),
  roomHubUrlRef: { value: "https://127.0.0.1:8099" },
}));

vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn(),
  isTauri: isTauriMock,
}));

vi.mock("@/features/settings/preferences", () => ({
  usePreferencesStore: {
    getState: () => ({
      init: vi.fn(async () => {}),
      roomHubUrl: roomHubUrlRef.value,
    }),
  },
}));

vi.mock("@/features/room/lib/credential", () => ({
  getRoomToken: vi.fn(async () => null),
}));

vi.mock("@/features/room/lib/hubApi", () => ({
  roomLoadTrustedCa: vi.fn(async () => null),
}));

import * as credentialMod from "@/features/room/lib/credential";
import * as clientMod from "@/features/room/lib/roomV2Client";
import { useRoomV2Store } from "@/features/room/store/roomV2Store";

describe("roomV2Store unified session/device auth", () => {
  beforeEach(() => {
    vi.restoreAllMocks();
    isTauriMock.mockReturnValue(false);
    roomHubUrlRef.value = "https://127.0.0.1:8099";
    vi.mocked(credentialMod.getRoomToken).mockResolvedValue(null);
    useRoomV2Store.getState().reset("main");
  });

  afterEach(() => {
    vi.unstubAllGlobals();
  });

  it("auto-connects same-origin with session cookie in browser mode", async () => {
    isTauriMock.mockReturnValue(false);
    roomHubUrlRef.value = "";
    vi.stubGlobal("window", { location: { origin: "https://hub.local:8099" } });

    const mockClient = {
      onEvent: vi.fn(() => () => {}),
      onSynced: vi.fn(() => () => {}),
      connect: vi.fn(async () => ({
        supported: true,
        features: ["task.v2", "decision.v2"],
        principal: {
          principal_id: "sam",
          kind: "human" as const,
          scopes: ["task:write", "decision:approve"],
        },
      })),
      sync: vi.fn(),
      sendCommand: vi.fn(),
      close: vi.fn(),
    };
    const spy = vi
      .spyOn(clientMod, "createRoomV2Client")
      .mockReturnValue(mockClient as unknown as clientMod.RoomV2Client);

    const ok = await useRoomV2Store.getState().init("main");
    expect(ok).toBe(true);
    expect(useRoomV2Store.getState().supported).toBe(true);
    expect(useRoomV2Store.getState().authMode).toBe("cookie");
    expect(useRoomV2Store.getState().principal?.principal_id).toBe("sam");
    expect(spy).toHaveBeenCalledWith(
      "https://hub.local:8099",
      "main",
      "",
      expect.objectContaining({ allowEmptyToken: true }),
    );
  });

  it("does not open a socket when remote hub has no paired device token", async () => {
    isTauriMock.mockReturnValue(true);
    roomHubUrlRef.value = "https://100.64.0.16:8099";
    vi.mocked(credentialMod.getRoomToken).mockResolvedValueOnce(null);
    const spy = vi.spyOn(clientMod, "createRoomV2Client");

    await useRoomV2Store.getState().init("main");
    expect(useRoomV2Store.getState().supported).toBe(false);
    expect(spy).not.toHaveBeenCalled();
  });

  it("uses unified paired device token for remote hub", async () => {
    isTauriMock.mockReturnValue(true);
    roomHubUrlRef.value = "https://100.64.0.16:8099";
    vi.mocked(credentialMod.getRoomToken).mockResolvedValueOnce(
      "device-token-abcdef1234567890abcdef1234567890",
    );

    const mockClient = {
      onEvent: vi.fn(() => () => {}),
      onSynced: vi.fn(() => () => {}),
      connect: vi.fn(async () => ({
        supported: true,
        features: ["task.v2"],
        principal: {
          principal_id: "sam",
          kind: "human" as const,
          scopes: ["task:write", "decision:approve"],
        },
      })),
      sync: vi.fn(),
      sendCommand: vi.fn(),
      close: vi.fn(),
    };
    const spy = vi
      .spyOn(clientMod, "createRoomV2Client")
      .mockReturnValue(mockClient as unknown as clientMod.RoomV2Client);

    const ok = await useRoomV2Store.getState().init("main");
    expect(ok).toBe(true);
    expect(useRoomV2Store.getState().authMode).toBe("device");
    expect(spy).toHaveBeenCalledWith(
      "https://100.64.0.16:8099",
      "main",
      "device-token-abcdef1234567890abcdef1234567890",
      expect.objectContaining({ allowEmptyToken: false }),
    );
  });

  it("degrades cleanly and records lastError when handshake fails", async () => {
    isTauriMock.mockReturnValue(true);
    roomHubUrlRef.value = "https://100.64.0.16:8099";
    vi.mocked(credentialMod.getRoomToken).mockResolvedValueOnce(
      "device-token-abcdef1234567890abcdef1234567890",
    );
    const mockClient = {
      onEvent: vi.fn(() => () => {}),
      onSynced: vi.fn(() => () => {}),
      connect: vi.fn(async () => ({
        supported: false,
        features: [],
        principal: null,
        error: "Server rejected Room v2 handshake.",
      })),
      sync: vi.fn(),
      sendCommand: vi.fn(),
      close: vi.fn(),
    };
    vi.spyOn(clientMod, "createRoomV2Client").mockReturnValue(
      mockClient as unknown as clientMod.RoomV2Client,
    );

    const ok = await useRoomV2Store.getState().init("main");
    expect(ok).toBe(false);
    expect(useRoomV2Store.getState().supported).toBe(false);
    expect(useRoomV2Store.getState().lastError).toBe(
      "Server rejected Room v2 handshake.",
    );
    expect(mockClient.sync).not.toHaveBeenCalled();
  });

  it("handshakes hello, streams sync events, and resyncs on revision_conflict", async () => {
    isTauriMock.mockReturnValue(true);
    roomHubUrlRef.value = "https://100.64.0.16:8099";
    vi.mocked(credentialMod.getRoomToken).mockResolvedValueOnce(
      "device-token-abcdef1234567890abcdef1234567890",
    );
    let emitEvent: ((ev: RoomV2Event) => void) | null = null;
    let emitSynced: ((after: number) => void) | null = null;

    const createdEvent: RoomV2Event = {
      v: 2,
      room_id: "main",
      seq: 1,
      event_id: "e1",
      at: "2026-12-25T01:00:01.000Z",
      actor_id: "alice",
      task_id: "T326",
      version: 1,
      kind: "task.created",
      data: {
        workspace_id: "IT",
        goal: "Check profile visibility",
        assignee: "node13/codex",
        scope: ["profile/"],
        acceptance: ["cross-role check"],
      },
    };

    const mockClient = {
      onEvent: vi.fn((cb: (ev: RoomV2Event) => void) => {
        emitEvent = cb;
        return () => {};
      }),
      onSynced: vi.fn((cb: (after: number) => void) => {
        emitSynced = cb;
        return () => {};
      }),
      connect: vi.fn(async () => ({
        supported: true,
        features: ["task.v2", "decision.v2"],
        principal: {
          principal_id: "alice",
          kind: "human" as const,
          scopes: ["chat", "task:write", "decision:approve"],
        },
      })),
      sync: vi.fn(() => {
        emitEvent?.(createdEvent);
        emitSynced?.(1);
      }),
      sendCommand: vi.fn(async () => ({
        v: 2 as const,
        room_id: "main",
        task_id: "T326",
        request_id: "req-1",
        result: "revision_conflict" as const,
        revision: 2,
      })),
      close: vi.fn(),
    };

    vi.spyOn(clientMod, "createRoomV2Client").mockReturnValue(
      mockClient as unknown as clientMod.RoomV2Client,
    );

    await useRoomV2Store.getState().init("main");
    expect(useRoomV2Store.getState().supported).toBe(true);
    expect(useRoomV2Store.getState().syncedAfter).toBe(1);
    expect(useRoomV2Store.getState().projection.tasks.T326?.goal).toBe(
      "Check profile visibility",
    );

    const res = await useRoomV2Store.getState().dispatch({
      v: 2,
      room_id: "main",
      task_id: "T326",
      request_id: "req-1",
      kind: "decision.resolve",
      data: {
        decision_id: "D1",
        choice_id: "approve",
        expected_revision: 1,
        reason: "ok",
      },
    });
    expect(res?.result).toBe("revision_conflict");
    expect(mockClient.sync).toHaveBeenCalledTimes(2);
  });
});
