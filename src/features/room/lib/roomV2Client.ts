import { roomSocketUrl } from "@/features/room/lib/roomClient";
import {
  openRoomSocket,
  type RoomSocketHandle,
} from "@/features/room/lib/roomTransport";
import {
  type AgentTelemetryView,
  makeRequestId,
  negotiateFeatures,
  type PrincipalV2,
  type RoomV2Command,
  type RoomV2Event,
  type RoomV2Feature,
  type RoomV2WriteResponse,
  type ScheduleRecommendationView,
} from "@/features/room/lib/roomV2";
import { isTauri } from "@tauri-apps/api/core";

export const ROOM_V2_SUBPROTOCOL = "room.v2";
export const ROOM_V2_WS_FEATURES: readonly RoomV2Feature[] = [
  "task.v2",
  "decision.v2",
  "artifact.sha256",
];

const HANDSHAKE_TIMEOUT_MS = 8_000;
const COMMAND_TIMEOUT_MS = 15_000;

export type RoomV2HelloResult = {
  supported: boolean;
  features: RoomV2Feature[];
  principal: PrincipalV2 | null;
  error?: string;
};

export type RoomV2ClientOptions = {
  allowEmptyToken?: boolean;
  caPem?: string;
};

type PendingCommand = {
  resolve: (res: RoomV2WriteResponse) => void;
  reject: (err: Error) => void;
  timer: ReturnType<typeof setTimeout>;
};

type PendingQuery = {
  resolve: (res: Record<string, unknown>) => void;
  reject: (err: Error) => void;
  timer: ReturnType<typeof setTimeout>;
};

export class RoomV2Client {
  #url: string;
  #roomId: string;
  #token: string;
  #allowEmptyToken: boolean;
  #caPem?: string;
  #socket: RoomSocketHandle | null = null;
  #pending = new Map<string, PendingCommand>();
  #pendingQueries = new Map<string, PendingQuery>();
  #eventListeners = new Set<(event: RoomV2Event) => void>();
  #syncedListeners = new Set<(after: number) => void>();
  #closed = false;

  constructor(
    baseUrl: string,
    roomId: string,
    token: string,
    options?: RoomV2ClientOptions,
  ) {
    this.#url = roomSocketUrl(baseUrl);
    this.#roomId = roomId;
    this.#token = token;
    this.#allowEmptyToken = options?.allowEmptyToken ?? false;
    this.#caPem = options?.caPem;
  }

  onEvent(handler: (event: RoomV2Event) => void): () => void {
    this.#eventListeners.add(handler);
    return () => this.#eventListeners.delete(handler);
  }

  onSynced(handler: (after: number) => void): () => void {
    this.#syncedListeners.add(handler);
    return () => this.#syncedListeners.delete(handler);
  }

  connect(): Promise<RoomV2HelloResult> {
    if (typeof WebSocket === "undefined" && !isTauri()) {
      return Promise.resolve({
        supported: false,
        features: [],
        principal: null,
      });
    }
    if (!this.#allowEmptyToken && !this.#token.trim()) {
      return Promise.resolve({
        supported: false,
        features: [],
        principal: null,
      });
    }

    return new Promise((resolve) => {
      let settled = false;
      let opened = false;
      let lastErrorReason: string | undefined;

      const finish = (result: RoomV2HelloResult) => {
        if (settled) return;
        settled = true;
        clearTimeout(timer);
        if (!result.supported) {
          this.close();
        }
        resolve(result);
      };

      const timer = setTimeout(
        () =>
          finish({
            supported: false,
            features: [],
            principal: null,
            error: "Room v2 handshake timed out.",
          }),
        HANDSHAKE_TIMEOUT_MS,
      );

      const handle = openRoomSocket({
        channel: "v2",
        url: this.#url,
        protocol: ROOM_V2_SUBPROTOCOL,
        token: this.#token || undefined,
        caPem: this.#caPem,
        handlers: {
          onOpen: () => {
            opened = true;
            handle.send(
              JSON.stringify({
                v: 2,
                kind: "hello",
                room_id: this.#roomId,
                token: this.#token,
                features: [...ROOM_V2_WS_FEATURES],
              }),
            );
          },
          onMessage: (raw) => {
            let msg: Record<string, unknown>;
            try {
              msg = JSON.parse(raw) as Record<string, unknown>;
            } catch {
              return;
            }

            if (!settled && msg.kind === "hello") {
              const negotiated = negotiateFeatures(
                ROOM_V2_WS_FEATURES,
                Array.isArray(msg.features) ? (msg.features as string[]) : [],
              );
              const principal =
                msg.principal && typeof msg.principal === "object"
                  ? (msg.principal as PrincipalV2)
                  : null;
              const supported = negotiated.includes("task.v2");
              finish({
                supported,
                features: negotiated,
                principal,
                error: supported
                  ? undefined
                  : "Server does not advertise Room v2 task capability.",
              });
              return;
            }

            if (
              msg.kind === "event" &&
              msg.event &&
              typeof msg.event === "object"
            ) {
              const event = msg.event as RoomV2Event;
              for (const listener of this.#eventListeners) {
                listener(event);
              }
              return;
            }

            if (msg.kind === "synced" && typeof msg.after === "number") {
              for (const listener of this.#syncedListeners) {
                listener(msg.after);
              }
              return;
            }

            if (
              msg.kind === "write_response" &&
              typeof msg.request_id === "string"
            ) {
              const pending = this.#pending.get(msg.request_id);
              if (pending) {
                this.#pending.delete(msg.request_id);
                clearTimeout(pending.timer);
                pending.resolve(msg as unknown as RoomV2WriteResponse);
              }
              return;
            }

            if (
              (msg.kind === "telemetry_list" ||
                msg.kind === "schedule_recommendation" ||
                msg.kind === "telemetry_response") &&
              typeof msg.request_id === "string"
            ) {
              const pending = this.#pendingQueries.get(msg.request_id);
              if (pending) {
                this.#pendingQueries.delete(msg.request_id);
                clearTimeout(pending.timer);
                pending.resolve(msg);
              }
            }
          },
          onError: (reason) => {
            if (reason) lastErrorReason = reason;
            if (!settled) {
              finish({
                supported: false,
                features: [],
                principal: null,
                error:
                  reason ||
                  (opened
                    ? "Room v2 connection error during handshake."
                    : "Unable to connect to Room v2 endpoint (check URL, HTTPS certificate trust, or server v2 config)."),
              });
            }
          },
          onClose: (reason) => {
            if (!settled) {
              const detail = reason || lastErrorReason;
              finish({
                supported: false,
                features: [],
                principal: null,
                error:
                  detail ||
                  (opened
                    ? "Server rejected Room v2 handshake (check credentials and room_id)."
                    : "Unable to connect to Room v2 endpoint (check URL, HTTPS certificate trust, or server v2 config)."),
              });
            }
            this.#failPending(new Error("room.v2 socket closed"));
          },
        },
      });
      this.#socket = handle;
    });
  }

  sync(after: number): void {
    const ws = this.#socket;
    if (!ws?.isOpen()) return;
    ws.send(
      JSON.stringify({
        v: 2,
        kind: "sync",
        room_id: this.#roomId,
        after,
      }),
    );
  }

  sendCommand(command: RoomV2Command): Promise<RoomV2WriteResponse> {
    const ws = this.#socket;
    if (!ws?.isOpen()) {
      return Promise.reject(new Error("room.v2 socket is not open"));
    }
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        this.#pending.delete(command.request_id);
        reject(new Error("room.v2 command timed out"));
      }, COMMAND_TIMEOUT_MS);

      this.#pending.set(command.request_id, { resolve, reject, timer });
      ws.send(JSON.stringify({ kind: "command", command }));
    });
  }

  #sendQuery(
    payload: Record<string, unknown>,
  ): Promise<Record<string, unknown>> {
    const ws = this.#socket;
    if (!ws?.isOpen()) {
      return Promise.reject(new Error("room.v2 socket is not open"));
    }
    const requestId = makeRequestId("q");
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        this.#pendingQueries.delete(requestId);
        reject(new Error("room.v2 query timed out"));
      }, COMMAND_TIMEOUT_MS);
      this.#pendingQueries.set(requestId, { resolve, reject, timer });
      ws.send(JSON.stringify({ ...payload, request_id: requestId }));
    });
  }

  async listTelemetry(): Promise<AgentTelemetryView[]> {
    const res = await this.#sendQuery({ kind: "telemetry.list" });
    return Array.isArray(res.telemetry)
      ? (res.telemetry as AgentTelemetryView[])
      : [];
  }

  async recommendSchedule(
    taskId: string,
  ): Promise<ScheduleRecommendationView | null> {
    const res = await this.#sendQuery({
      kind: "schedule.recommend",
      task_id: taskId,
    });
    if (res.result !== "ok" || !res.recommendation) return null;
    return res.recommendation as ScheduleRecommendationView;
  }

  close(): void {
    this.#closed = true;
    this.#failPending(new Error("room.v2 client closed"));
    if (this.#socket) {
      try {
        this.#socket.close();
      } catch {
        // ignore close errors
      }
      this.#socket = null;
    }
  }

  get isClosed(): boolean {
    return this.#closed;
  }

  #failPending(err: Error): void {
    for (const [id, pending] of this.#pending) {
      clearTimeout(pending.timer);
      pending.reject(err);
      this.#pending.delete(id);
    }
    for (const [id, pending] of this.#pendingQueries) {
      clearTimeout(pending.timer);
      pending.reject(err);
      this.#pendingQueries.delete(id);
    }
  }
}

export function createRoomV2Client(
  baseUrl: string,
  roomId: string,
  token: string,
  options?: RoomV2ClientOptions,
): RoomV2Client {
  return new RoomV2Client(baseUrl, roomId, token, options);
}
