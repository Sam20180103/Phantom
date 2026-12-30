import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const { invokeMock, isTauriMock, listenMock } = vi.hoisted(() => ({
  invokeMock: vi.fn(),
  isTauriMock: vi.fn(() => false),
  listenMock: vi.fn(),
}));

vi.mock("@tauri-apps/api/core", () => ({
  invoke: invokeMock,
  isTauri: isTauriMock,
}));

vi.mock("@tauri-apps/api/event", () => ({
  listen: listenMock,
}));

import { openRoomSocket } from "@/features/room/lib/roomTransport";

describe("openRoomSocket desktop Tauri transport", () => {
  beforeEach(() => {
    invokeMock.mockReset();
    listenMock.mockReset();
    isTauriMock.mockReturnValue(true);
  });

  afterEach(() => {
    isTauriMock.mockReturnValue(false);
  });

  it("subscribes to Tauri events, connects via room_ws_connect, sends, and closes", async () => {
    const handlersByEvent = new Map<string, (ev: { payload: unknown }) => void>();
    const unlistenFns: ReturnType<typeof vi.fn>[] = [];

    listenMock.mockImplementation(
      async (event: string, cb: (ev: { payload: unknown }) => void) => {
        handlersByEvent.set(event, cb);
        const off = vi.fn();
        unlistenFns.push(off);
        return off;
      },
    );
    invokeMock.mockResolvedValue(undefined);

    const onOpen = vi.fn();
    const onMessage = vi.fn();
    const onClose = vi.fn();
    const onError = vi.fn();

    const handle = openRoomSocket({
      channel: "v2",
      url: "wss://100.64.0.16:8099/room/client",
      protocol: "room.v2",
      token: "tok-123",
      caPem: "-----BEGIN CERTIFICATE-----\nTEST\n-----END CERTIFICATE-----",
      handlers: { onOpen, onMessage, onClose, onError },
    });

    await vi.waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith("room_ws_connect", {
        channel: "v2",
        url: "wss://100.64.0.16:8099/room/client",
        protocol: "room.v2",
        token: "tok-123",
        caPem: "-----BEGIN CERTIFICATE-----\nTEST\n-----END CERTIFICATE-----",
      });
    });

    expect(onOpen).toHaveBeenCalledTimes(1);
    expect(handle.isOpen()).toBe(true);

    // Status "open" arriving again must not double-fire onOpen
    handlersByEvent.get("phantom:room-status")?.({
      payload: { channel: "v2", state: "open" },
    });
    expect(onOpen).toHaveBeenCalledTimes(1);

    // Messages on phantom:room-v2-msg forward to onMessage
    handlersByEvent.get("phantom:room-v2-msg")?.({
      payload: { text: '{"kind":"hello"}' },
    });
    expect(onMessage).toHaveBeenCalledWith('{"kind":"hello"}');

    // Sending invokes room_ws_send
    handle.send('{"kind":"sync"}');
    expect(invokeMock).toHaveBeenCalledWith("room_ws_send", {
      channel: "v2",
      text: '{"kind":"sync"}',
    });

    // Closing invokes room_ws_close and unregisters listeners
    handle.close();
    expect(handle.isOpen()).toBe(false);
    expect(invokeMock).toHaveBeenCalledWith("room_ws_close", {
      channel: "v2",
    });
    expect(unlistenFns).toHaveLength(2);
    for (const off of unlistenFns) {
      expect(off).toHaveBeenCalledTimes(1);
    }
  });

  it("propagates room_ws_connect rejection as a single error and close without duplicating onError", async () => {
    const handlersByEvent = new Map<string, (ev: { payload: unknown }) => void>();
    const unlistenFns: ReturnType<typeof vi.fn>[] = [];
    listenMock.mockImplementation(
      async (event: string, cb: (ev: { payload: unknown }) => void) => {
        handlersByEvent.set(event, cb);
        const off = vi.fn();
        unlistenFns.push(off);
        return off;
      },
    );
    invokeMock.mockImplementationOnce(async () => {
      handlersByEvent.get("phantom:room-status")?.({
        payload: {
          channel: "v1",
          state: "error",
          reason: "TLS certificate untrusted",
        },
      });
      throw new Error("TLS certificate untrusted");
    });

    const onOpen = vi.fn();
    const onError = vi.fn();
    const onClose = vi.fn();

    openRoomSocket({
      channel: "v1",
      url: "wss://100.64.0.16:8099/room/client",
      handlers: { onOpen, onMessage: vi.fn(), onError, onClose },
    });

    await vi.waitFor(() => {
      expect(onClose).toHaveBeenCalledWith("TLS certificate untrusted");
    });
    expect(onOpen).not.toHaveBeenCalled();
    expect(onError).toHaveBeenCalledTimes(1);
    expect(onError).toHaveBeenCalledWith("TLS certificate untrusted");
    expect(onClose).toHaveBeenCalledTimes(1);
    for (const off of unlistenFns) {
      expect(off).toHaveBeenCalledTimes(1);
    }
  });

  it("cleans up listeners and invokes onClose when a mid-stream error is followed by closed", async () => {
    const handlersByEvent = new Map<string, (ev: { payload: unknown }) => void>();
    const unlistenFns: ReturnType<typeof vi.fn>[] = [];
    listenMock.mockImplementation(
      async (event: string, cb: (ev: { payload: unknown }) => void) => {
        handlersByEvent.set(event, cb);
        const off = vi.fn();
        unlistenFns.push(off);
        return off;
      },
    );
    invokeMock.mockResolvedValue(undefined);

    const onOpen = vi.fn();
    const onError = vi.fn();
    const onClose = vi.fn();

    const handle = openRoomSocket({
      channel: "v1",
      url: "wss://100.64.0.16:8099/room/client",
      handlers: { onOpen, onMessage: vi.fn(), onError, onClose },
    });

    await vi.waitFor(() => expect(onOpen).toHaveBeenCalledTimes(1));
    expect(handle.isOpen()).toBe(true);

    handlersByEvent.get("phantom:room-status")?.({
      payload: { channel: "v1", state: "error", reason: "connection reset" },
    });
    handlersByEvent.get("phantom:room-status")?.({
      payload: { channel: "v1", state: "closed" },
    });

    expect(onError).toHaveBeenCalledTimes(1);
    expect(onError).toHaveBeenCalledWith("connection reset");
    expect(onClose).toHaveBeenCalledTimes(1);
    expect(onClose).toHaveBeenCalledWith("connection reset");
    expect(handle.isOpen()).toBe(false);
    for (const off of unlistenFns) {
      expect(off).toHaveBeenCalledTimes(1);
    }
  });
});
