/**
 * A WebSocket connection to a room on another machine.
 *
 * The browser a hub serves already reaches its own room through the app's
 * transport. This is for every other client (the desktop app above all) which
 * is served by nobody and has to say where the room is and who it is.
 *
 * On desktop (Tauri), sockets run through the Rust room_bridge transport so
 * user-trusted self-signed CA certificates work without system keychain edits.
 * On browsers, native WebSocket is used.
 */

import {
  openRoomSocket,
  type RoomSocketHandle,
} from "@/features/room/lib/roomTransport";

const RECONNECT_MIN_MS = 1_000;
const RECONNECT_MAX_MS = 30_000;
const AUTH_TIMEOUT_MS = 10_000;
export const INVOKE_TIMEOUT_MS = 15_000;
export const SILENCE_MS = 60_000;

type Pending = { resolve: (v: unknown) => void; reject: (e: Error) => void };

/** Turns what a person types into the socket URL. */
export function roomSocketUrl(base: string): string {
  const trimmed = base.trim().replace(/\/+$/, "");
  const withScheme = /^[a-z]+:\/\//i.test(trimmed)
    ? trimmed
    : `https://${trimmed}`;
  return `${withScheme.replace(/^http/i, "ws")}/room/client`;
}

export class RoomClient {
  #url: string;
  #token: string;
  #caPem?: string;
  #socket: RoomSocketHandle | null = null;
  #pending = new Map<number, Pending>();
  #nextReq = 1;
  #events = new Set<(payload: unknown) => void>();
  #opens = new Set<() => void>();
  #closed = false;
  #backoff = RECONNECT_MIN_MS;
  #reconnectTimer: ReturnType<typeof setTimeout> | null = null;
  #firstReady: Promise<void>;

  constructor(base: string, token: string, caPem?: string) {
    this.#url = roomSocketUrl(base);
    this.#token = token;
    this.#caPem = caPem;
    let settle!: () => void;
    let fail!: (e: Error) => void;
    this.#firstReady = new Promise((res, rej) => {
      settle = res;
      fail = rej;
    });
    this.#connect(settle, fail);
  }

  /** Awaits the first successful connection. Later drops reconnect silently. */
  ready(): Promise<void> {
    return this.#firstReady;
  }

  /** Fires whenever a connection is (re)established, so callers can refill. */
  onOpen(handler: () => void): () => void {
    this.#opens.add(handler);
    return () => this.#opens.delete(handler);
  }

  onEvent(handler: (payload: unknown) => void): () => void {
    this.#events.add(handler);
    return () => this.#events.delete(handler);
  }

  invoke<T>(cmd: string, args: unknown = {}): Promise<T> {
    const socket = this.#socket;
    if (!socket?.isOpen()) {
      return Promise.reject(new Error("not connected to the room"));
    }
    return new Promise<T>((resolve, reject) => {
      const req = this.#nextReq++;
      const timer = setTimeout(() => {
        this.#pending.delete(req);
        reject(new Error("the room did not answer"));
      }, INVOKE_TIMEOUT_MS);
      this.#pending.set(req, {
        resolve: (v) => {
          clearTimeout(timer);
          resolve(v as T);
        },
        reject: (e) => {
          clearTimeout(timer);
          reject(e);
        },
      });
      socket.send(JSON.stringify({ type: "invoke", req, cmd, args }));
    });
  }

  close(): void {
    this.#closed = true;
    if (this.#reconnectTimer !== null) {
      clearTimeout(this.#reconnectTimer);
      this.#reconnectTimer = null;
    }
    this.#socket?.close();
    this.#socket = null;
    this.#failPending(new Error("room connection closed"));
  }

  #connect(settle: () => void, fail: (e: Error) => void): void {
    if (this.#closed) return;

    let authed = false;
    let heard = Date.now();
    let keepsAlive = false;
    let lastReason: string | undefined;

    let handle: RoomSocketHandle;

    const authTimer = setTimeout(() => handle?.close(), AUTH_TIMEOUT_MS);
    const watchdog = setInterval(() => {
      if (keepsAlive && Date.now() - heard > SILENCE_MS) handle?.close();
    }, SILENCE_MS / 6);

    handle = openRoomSocket({
      channel: "v1",
      url: this.#url,
      token: this.#token,
      caPem: this.#caPem,
      handlers: {
        onOpen: () => {
          handle.send(JSON.stringify({ type: "auth", token: this.#token }));
        },
        onMessage: (data) => {
          heard = Date.now();
          let msg: {
            type?: string;
            req?: number;
            ok?: unknown;
            err?: string;
            payload?: unknown;
          };
          try {
            msg = JSON.parse(data);
          } catch {
            return;
          }

          if (msg.type === "keepalive") {
            keepsAlive = true;
            return;
          }
          if (msg.type === "ready") {
            clearTimeout(authTimer);
            authed = true;
            this.#socket = handle;
            this.#backoff = RECONNECT_MIN_MS;
            settle();
            for (const h of this.#opens) h();
            return;
          }
          if (msg.type === "result" && msg.req !== undefined) {
            const p = this.#pending.get(msg.req);
            this.#pending.delete(msg.req);
            if (msg.err !== undefined) p?.reject(new Error(msg.err));
            else p?.resolve(msg.ok);
            return;
          }
          if (msg.type === "event") {
            for (const h of this.#events) h(msg.payload);
          }
        },
        onError: (reason) => {
          if (reason) lastReason = reason;
        },
        onClose: (reason) => {
          clearTimeout(authTimer);
          clearInterval(watchdog);
          this.#socket = null;
          this.#failPending(new Error("room connection lost"));
          if (this.#closed) return;
          const detail = reason || lastReason;
          if (!authed) {
            fail(
              new Error(
                detail
                  ? `could not join the room at ${this.#url}: ${detail}`
                  : `could not join the room at ${this.#url}`,
              ),
            );
          }
          this.#reconnectTimer = setTimeout(
            () => this.#connect(settle, fail),
            this.#backoff,
          );
          this.#backoff = Math.min(this.#backoff * 2, RECONNECT_MAX_MS);
        },
      },
    });
  }

  #failPending(error: Error): void {
    for (const p of this.#pending.values()) p.reject(error);
    this.#pending.clear();
  }
}
