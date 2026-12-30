import { RoomClient } from "@/features/room/lib/roomClient";
import { currentWorkspaceEnv } from "@/features/workspace";
import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";

/** `agent === null` means a human at that server. */
export type Participant = {
  peer: string;
  agent: string | null;
};

/**
 * A pointer to content that lives outside the message. These two are the whole
 * surface a remote participant can read; there is no arbitrary-path variant.
 */
export type RoomRef =
  | { kind: "handoff"; peer: string; file: string }
  | { kind: "blob"; peer: string; id: string };

export type RoomMsg = {
  /** Server-assigned, monotonic. Used to dedupe and to detect gaps. */
  seq: number;
  ts: number;
  from: Participant;
  mentions: Participant[];
  text: string;
  refs: RoomRef[];
  kind?: "say" | "notice";
};

/** One mentionable participant, as the roster reports it. */
export type RosterEntry = {
  /** `peer/agent`, or `peer/human`. Stable identity, used in `@` completion. */
  id: string;
  peer: string;
  agent: string | null;
  role: string | null;
  running: boolean;
  state?: string | null;
};

/** Text to keep as a file on the server this client talks to, and reference. */
export type Attachment = { name: string; text: string };

/** The server's own limits, so a post is shaped to fit before it is sent. */
export const MAX_MESSAGE_BYTES = 8000;
export const MAX_ATTACHMENT_BYTES = 64 * 1024;
export const MAX_ATTACHMENTS = 4;

/**
 * Shapes an outgoing message, moving over-long text into an attachment while
 * preserving the opening line where mentions live.
 */
export function composePost(
  text: string,
  attached: Attachment[],
): { text: string; attach: Attachment[] } | null {
  let body = text.trim();
  const attach = [...attached];
  if (new TextEncoder().encode(body).length > MAX_MESSAGE_BYTES) {
    attach.push({ name: "message.txt", text: body });
    const first = body.split("\n")[0];
    body = `${first.length <= 400 ? first : body.slice(0, 200)} … (full text attached)`;
  }
  if (!body && attach.length)
    body = `📎 ${attach.map((a) => a.name).join(", ")}`;
  return body ? { text: body, attach } : null;
}

/** Server push: either a message, or a notice that this client fell behind. */
export type RoomEvent =
  | {
      kind: "message";
      message: RoomMsg;
      epoch?: string;
    }
  | { kind: "lagged"; missed: number };

let remote: RoomClient | null = null;

/** Points the room at another machine, or back at this one when `hub` is null. */
export async function connectRoom(
  hub: { url: string; token: string; caPem?: string } | null,
): Promise<void> {
  remote?.close();
  remote = null;
  if (!hub) return;
  const client = new RoomClient(hub.url, hub.token, hub.caPem);
  try {
    await client.ready();
  } catch (e) {
    client.close();
    throw e;
  }
  remote = client;
}

export function isRemote(): boolean {
  return remote !== null;
}

function call<T>(cmd: string, args: Record<string, unknown>): Promise<T> {
  return remote ? remote.invoke<T>(cmd, args) : invoke<T>(cmd, args);
}

export function participantId(p: Participant): string {
  return `${p.peer}/${p.agent ?? "human"}`;
}

/**
 * Clean display label for Room messages and roster entries:
 * - Agents show as `owner/agent` (or `peer/agent`).
 * - Humans with real usernames show directly as `username` (instead of `sam/human`).
 */
export function formatParticipantLabel(p: Participant): string {
  if (p.agent) {
    return `${p.peer}/${p.agent}`;
  }
  if (p.peer && p.peer !== "local") {
    return p.peer;
  }
  return "local/human";
}

export async function postMessage(
  text: string,
  refs: RoomRef[] = [],
  attach: Attachment[] = [],
): Promise<RoomMsg | null> {
  return call<RoomMsg | null>("room_post", { text, refs, attach });
}

export const DEFAULT_HISTORY_LIMIT = 100;

export type HistoryPage = {
  room: string;
  localPeer: string;
  epoch?: string;
  messages: RoomMsg[];
  hasMore?: boolean;
};

export type HistoryQuery = {
  since?: number;
  before?: number;
  limit?: number;
};

export type PruneHistoryRequest =
  | { mode: "keep_last"; keep: number }
  | { mode: "before_seq"; before_seq: number }
  | { mode: "by_seqs"; seqs: number[] }
  | { mode: "notices_only" };

export type PruneHistoryResult = {
  removed: number;
  remaining: number;
  backupFile?: string;
  epoch: string;
};

export async function history(
  query?: number | HistoryQuery,
): Promise<HistoryPage> {
  const args: Record<string, unknown> =
    typeof query === "number"
      ? { since: query }
      : query
        ? {
            ...(query.since !== undefined ? { since: query.since } : {}),
            ...(query.before !== undefined ? { before: query.before } : {}),
            ...(query.limit !== undefined ? { limit: query.limit } : {}),
          }
        : {};
  return call<HistoryPage>("room_history", args);
}

export async function clearRoomHistory(
  spec: PruneHistoryRequest,
): Promise<PruneHistoryResult> {
  const resp = await fetch("/api/room/history/clear", {
    method: "POST",
    credentials: "same-origin",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(spec),
  });
  const body = (await resp.json().catch(() => ({}))) as Record<string, unknown>;
  if (!resp.ok) {
    throw new Error(
      typeof body.error === "string"
        ? body.error
        : `HTTP ${resp.status} clearing room history`,
    );
  }
  return body as unknown as PruneHistoryResult;
}

export async function peek(target: string): Promise<string> {
  return call<string>("room_peek", { target });
}

export async function roster(cwd: string): Promise<RosterEntry[]> {
  try {
    const args = remote ? {} : { cwd, workspace: currentWorkspaceEnv() };
    return await call<RosterEntry[]>("room_roster", args);
  } catch {
    return [];
  }
}

export function onRoomEvent(
  handler: (e: RoomEvent) => void,
): Promise<UnlistenFn> {
  if (remote) {
    return Promise.resolve(remote.onEvent((p) => handler(p as RoomEvent)));
  }
  return listen<RoomEvent>("room:event", (e) => handler(e.payload));
}

export function onRoomConnected(handler: () => void): Promise<UnlistenFn> {
  if (remote) return Promise.resolve(remote.onOpen(handler));
  return listen("phantom:connected", () => handler());
}
