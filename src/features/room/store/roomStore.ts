import { getRoomToken, setRoomToken } from "@/features/room/lib/credential";
import {
  clearRoomSessionMeta,
  fetchAuthMe,
  getRoomSessionMeta,
  revokeDevice,
  roomLoadTrustedCa,
} from "@/features/room/lib/hubApi";
import {
  type Attachment,
  clearRoomHistory,
  connectRoom,
  DEFAULT_HISTORY_LIMIT,
  roster as fetchRoster,
  history,
  onRoomConnected,
  onRoomEvent,
  type PruneHistoryRequest,
  type PruneHistoryResult,
  postMessage,
  type RoomMsg,
  type RoomRef,
  type RosterEntry,
} from "@/features/room/lib/room";
import { usePreferencesStore } from "@/features/settings/preferences";
import { setRoomHubUrl } from "@/features/settings/store";
import { isTauri } from "@tauri-apps/api/core";
import type { UnlistenFn } from "@tauri-apps/api/event";
import { create } from "zustand";

export const MAX_MESSAGES = 500;

export function isStandaloneRoomPage(): boolean {
  if (isTauri() || typeof window === "undefined") return false;
  const p = window.location.pathname;
  return p === "/room" || p === "/room.html";
}

const unlisteners: UnlistenFn[] = [];

type RoomStoreState = {
  messages: RoomMsg[];
  roster: RosterEntry[];
  localPeer: string;
  currentUser: string | null;
  currentRole: string | null;
  deviceId: string | null;
  room: string;
  /** The hub this room lives on, or null when it is this server's own. */
  hub: string | null;
  /** Set when the server told us we fell behind; cleared by the refill. */
  gap: boolean;
  /** The log the held messages belong to; see `history`. */
  epoch: string | null;
  hasOlder: boolean;
  loadingOlder: boolean;
  unavailable: string | null;
  subscribed: boolean;
  /** Idempotent: safe to call from every mount. */
  subscribe: () => Promise<void>;
  /** Pulls whatever arrived after the newest message we hold. */
  refill: () => Promise<void>;
  /** Loads an earlier page of messages before the oldest currently held. */
  loadOlder: () => Promise<void>;
  /** Discards held messages and loads a fresh latest page (e.g. after pruning). */
  reloadHistory: () => Promise<void>;
  /** Admin-only selective prune on the Hub, then reloads the current window. */
  clearHistory: (spec: PruneHistoryRequest) => Promise<PruneHistoryResult>;
  /** Re-reads the hub settings and reconnects. Call after changing them. */
  reconnect: () => Promise<void>;
  /** Disconnects from the remote hub, clearing local tokens and optionally revoking the device. */
  disconnect: (options?: { revoke?: boolean }) => Promise<void>;
  refreshRoster: (cwd: string) => Promise<void>;
  send: (
    text: string,
    refs?: RoomRef[],
    attach?: Attachment[],
  ) => Promise<void>;
};

export function mergeMessages(
  existing: RoomMsg[],
  incoming: RoomMsg[],
): RoomMsg[] {
  const bySeq = new Map(existing.map((m) => [m.seq, m]));
  for (const m of incoming) bySeq.set(m.seq, m);
  const all = [...bySeq.values()].sort((a, b) => a.seq - b.seq);
  return all.length > MAX_MESSAGES ? all.slice(-MAX_MESSAGES) : all;
}

export const useRoomStore = create<RoomStoreState>((set, get) => ({
  messages: [],
  roster: [],
  localPeer: "local",
  currentUser: null,
  currentRole: null,
  deviceId: null,
  room: "",
  gap: false,
  epoch: null,
  hasOlder: false,
  loadingOlder: false,
  hub: null,
  unavailable: null,
  subscribed: false,

  subscribe: async () => {
    if (get().subscribed) return;
    set({ subscribed: true });

    const standalone = isStandaloneRoomPage();

    if (standalone) {
      let currentUser: string | null = null;
      let currentRole: string | null = null;
      try {
        const me = await fetchAuthMe();
        if (me.authenticated) {
          currentUser = me.username ?? null;
          currentRole = me.role ?? null;
        }
      } catch {
        // Proceed to cookie-preauth socket; server rejects if unauthenticated.
      }
      try {
        await connectRoom({ url: window.location.origin, token: "" });
        set({
          hub: null,
          currentUser,
          currentRole,
          deviceId: null,
        });
      } catch (e) {
        set({
          unavailable: (e as Error).message,
          subscribed: false,
          hub: null,
          currentUser,
          currentRole,
        });
        return;
      }
    } else {
      await usePreferencesStore.getState().init();
      const hubUrl = usePreferencesStore.getState().roomHubUrl.trim();
      const meta = getRoomSessionMeta();

      if (hubUrl) {
        const token = await getRoomToken();
        let caPem: string | undefined;
        if (isTauri()) {
          try {
            caPem = (await roomLoadTrustedCa(hubUrl)) ?? undefined;
          } catch {
            caPem = undefined;
          }
        }
        try {
          await connectRoom({ url: hubUrl, token: token ?? "", caPem });
          set({
            hub: hubUrl,
            currentUser: meta?.hubUrl === hubUrl ? (meta.user ?? null) : null,
            currentRole: meta?.hubUrl === hubUrl ? (meta.role ?? null) : null,
            deviceId: meta?.hubUrl === hubUrl ? (meta.deviceId ?? null) : null,
          });
        } catch (e) {
          set({
            unavailable: (e as Error).message,
            subscribed: false,
            hub: hubUrl,
          });
          return;
        }
      } else if (!isTauri()) {
        try {
          const me = await fetchAuthMe();
          if (me.authenticated) {
            set({
              currentUser: me.username ?? null,
              currentRole: me.role ?? null,
            });
            if (me.role === "room-only") {
              await connectRoom({ url: window.location.origin, token: "" });
            }
          }
        } catch {
          // Older server or unauthenticated session.
        }
      }
    }

    unlisteners.push(
      await onRoomEvent((e) => {
        if (e.kind === "message") {
          const held = get().epoch;
          if (e.epoch && held && e.epoch !== held) {
            void get().refill();
            return;
          }
          set((s) => ({ messages: mergeMessages(s.messages, [e.message]) }));
          return;
        }
        set({ gap: true });
        void get().refill();
      }),
    );

    unlisteners.push(await onRoomConnected(() => void get().refill()));
    await get().refill();
  },

  refill: async () => {
    const held = get().messages;
    const isInitial = held.length === 0;
    try {
      const h = isInitial
        ? await history({ limit: DEFAULT_HISTORY_LIMIT })
        : await history(held[held.length - 1]?.seq);
      const known = get().epoch;
      if (h.epoch && known && h.epoch !== known) {
        const fresh = await history({ limit: DEFAULT_HISTORY_LIMIT });
        set({
          messages: mergeMessages([], fresh.messages),
          epoch: fresh.epoch ?? null,
          hasOlder: Boolean(fresh.hasMore),
          localPeer: fresh.localPeer,
          room: fresh.room,
          gap: false,
          unavailable: null,
        });
        return;
      }
      set((s) => ({
        messages: mergeMessages(s.messages, h.messages),
        epoch: h.epoch ?? s.epoch,
        hasOlder: isInitial ? Boolean(h.hasMore) : s.hasOlder,
        localPeer: h.localPeer,
        room: h.room,
        gap: false,
        unavailable: null,
      }));
    } catch (e) {
      set({ unavailable: (e as Error).message ?? String(e), gap: false });
    }
  },

  loadOlder: async () => {
    const state = get();
    if (state.loadingOlder || !state.hasOlder || state.messages.length === 0) {
      return;
    }
    const oldest = state.messages[0].seq;
    set({ loadingOlder: true });
    try {
      const page = await history({
        before: oldest,
        limit: DEFAULT_HISTORY_LIMIT,
      });
      set((s) => ({
        messages: mergeMessages(s.messages, page.messages),
        hasOlder: Boolean(page.hasMore),
        loadingOlder: false,
      }));
    } catch {
      set({ loadingOlder: false });
    }
  },

  reloadHistory: async () => {
    try {
      const fresh = await history({ limit: DEFAULT_HISTORY_LIMIT });
      set({
        messages: mergeMessages([], fresh.messages),
        epoch: fresh.epoch ?? null,
        hasOlder: Boolean(fresh.hasMore),
        localPeer: fresh.localPeer,
        room: fresh.room,
        gap: false,
        unavailable: null,
      });
    } catch (e) {
      set({ unavailable: (e as Error).message ?? String(e), gap: false });
    }
  },

  clearHistory: async (spec) => {
    const res = await clearRoomHistory(spec);
    await get().reloadHistory();
    return res;
  },

  reconnect: async () => {
    for (const off of unlisteners.splice(0)) off();
    await connectRoom(null);
    set({
      subscribed: false,
      messages: [],
      roster: [],
      hub: null,
      unavailable: null,
      epoch: null,
    });
    await get().subscribe();
  },

  disconnect: async (options) => {
    const { hub, deviceId } = get();
    if (options?.revoke && deviceId) {
      try {
        await revokeDevice(deviceId, hub);
      } catch {
        // Proceed with local cleanup even if server is unreachable.
      }
    }
    for (const off of unlisteners.splice(0)) off();
    await connectRoom(null);
    await setRoomHubUrl("");
    await setRoomToken("");
    clearRoomSessionMeta();
    set({
      subscribed: false,
      messages: [],
      roster: [],
      hub: null,
      currentUser: null,
      currentRole: null,
      deviceId: null,
      room: "",
      unavailable: null,
      epoch: null,
    });
    await get().subscribe();
  },

  refreshRoster: async (cwd) => set({ roster: await fetchRoster(cwd) }),

  send: async (text, refs = [], attach = []) => {
    const msg = await postMessage(text, refs, attach);
    if (msg) set((s) => ({ messages: mergeMessages(s.messages, [msg]) }));
  },
}));
