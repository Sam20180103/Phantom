import { isTauri } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import {
  roomWsClose,
  roomWsConnect,
  roomWsSend,
} from "@/features/room/lib/hubApi";

export type RoomWsChannel = "v1" | "v2";

export type RoomSocketHandlers = {
  onOpen: () => void;
  onMessage: (text: string) => void;
  onClose: (reason?: string) => void;
  onError: (reason?: string) => void;
};

export type RoomSocketHandle = {
  send: (text: string) => void;
  close: () => void;
  isOpen: () => boolean;
};

type WsMsgPayload = { text?: string };
type WsStatusPayload = {
  channel?: string;
  state?: "open" | "closed" | "error";
  reason?: string;
};

/**
 * Opens a Room WebSocket connection over the host-appropriate transport:
 * - Browser: native WebSocket
 * - Desktop (Tauri): Rust tokio-tungstenite bridge (system roots + trusted CA)
 */
export function openRoomSocket(params: {
  channel: RoomWsChannel;
  url: string;
  protocol?: string;
  token?: string;
  caPem?: string;
  handlers: RoomSocketHandlers;
}): RoomSocketHandle {
  if (isTauri()) {
    return openTauriRoomSocket(params);
  }
  return openBrowserRoomSocket(params);
}

function openBrowserRoomSocket(params: {
  url: string;
  protocol?: string;
  handlers: RoomSocketHandlers;
}): RoomSocketHandle {
  let closed = false;
  let socket: WebSocket | null = null;

  try {
    socket = params.protocol
      ? new WebSocket(params.url, params.protocol)
      : new WebSocket(params.url);
  } catch (e) {
    closed = true;
    const reason = e instanceof Error ? e.message : String(e);
    queueMicrotask(() => {
      params.handlers.onError(reason);
      params.handlers.onClose(reason);
    });
    return {
      send: () => {},
      close: () => {},
      isOpen: () => false,
    };
  }

  socket.onopen = () => {
    if (closed) return;
    params.handlers.onOpen();
  };

  socket.onmessage = (event) => {
    if (closed || typeof event.data !== "string") return;
    params.handlers.onMessage(event.data);
  };

  socket.onerror = () => {
    if (closed) return;
    params.handlers.onError();
  };

  socket.onclose = () => {
    if (closed) return;
    closed = true;
    params.handlers.onClose();
  };

  return {
    send: (text: string) => {
      if (closed || !socket || socket.readyState !== WebSocket.OPEN) return;
      socket.send(text);
    },
    close: () => {
      if (closed) return;
      closed = true;
      try {
        socket?.close();
      } catch {
        // ignore close errors
      }
      socket = null;
    },
    isOpen: () => !closed && !!socket && socket.readyState === WebSocket.OPEN,
  };
}

function openTauriRoomSocket(params: {
  channel: RoomWsChannel;
  url: string;
  protocol?: string;
  token?: string;
  caPem?: string;
  handlers: RoomSocketHandlers;
}): RoomSocketHandle {
  let closed = false;
  let open = false;
  let didError = false;
  let lastErrorReason: string | undefined;
  let unlistenMsg: UnlistenFn | null = null;
  let unlistenStatus: UnlistenFn | null = null;

  const cleanupListeners = () => {
    unlistenMsg?.();
    unlistenMsg = null;
    unlistenStatus?.();
    unlistenStatus = null;
  };

  const msgEventName =
    params.channel === "v1" ? "phantom:room-v1-msg" : "phantom:room-v2-msg";

  const emitOpenOnce = () => {
    if (closed || open) return;
    open = true;
    params.handlers.onOpen();
  };

  const emitErrorOnce = (reason?: string) => {
    if (closed || didError) return;
    didError = true;
    if (reason) lastErrorReason = reason;
    params.handlers.onError(reason);
  };

  const finalizeClose = (reason?: string) => {
    if (closed) return;
    open = false;
    closed = true;
    cleanupListeners();
    params.handlers.onClose(reason ?? lastErrorReason);
  };

  void (async () => {
    try {
      const offMsg = await listen<WsMsgPayload>(msgEventName, (ev) => {
        if (closed) return;
        if (typeof ev.payload?.text === "string") {
          params.handlers.onMessage(ev.payload.text);
        }
      });
      if (closed) {
        offMsg();
        return;
      }
      unlistenMsg = offMsg;

      const offStatus = await listen<WsStatusPayload>(
        "phantom:room-status",
        (ev) => {
          if (closed) return;
          if (ev.payload?.channel !== params.channel) return;
          if (ev.payload.state === "open") {
            emitOpenOnce();
          } else if (ev.payload.state === "error") {
            emitErrorOnce(ev.payload.reason);
          } else if (ev.payload.state === "closed") {
            finalizeClose(ev.payload.reason);
          }
        },
      );
      if (closed) {
        offStatus();
        cleanupListeners();
        return;
      }
      unlistenStatus = offStatus;

      await roomWsConnect({
        channel: params.channel,
        url: params.url,
        protocol: params.protocol,
        token: params.token,
        caPem: params.caPem,
      });

      if (closed) {
        void roomWsClose(params.channel).catch(() => {});
        return;
      }
      emitOpenOnce();
    } catch (e) {
      if (closed) return;
      const reason = e instanceof Error ? e.message : String(e);
      emitErrorOnce(reason);
      finalizeClose(reason);
    }
  })();

  return {
    send: (text: string) => {
      if (closed || !open) return;
      void roomWsSend(params.channel, text).catch(() => {});
    },
    close: () => {
      if (closed) return;
      closed = true;
      open = false;
      cleanupListeners();
      void roomWsClose(params.channel).catch(() => {});
    },
    isOpen: () => !closed && open,
  };
}
