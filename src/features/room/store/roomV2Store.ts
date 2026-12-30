import { getRoomToken } from "@/features/room/lib/credential";
import { roomLoadTrustedCa } from "@/features/room/lib/hubApi";
import { normalizeHubUrl } from "@/features/room/lib/pairCode";
import {
  type AgentTelemetryView,
  applyRoomV2Event,
  createRoomV2Projection,
  type PrincipalV2,
  type RoomV2Command,
  type RoomV2Event,
  type RoomV2Feature,
  type RoomV2Projection,
  type RoomV2WriteResponse,
  type ScheduleRecommendationView,
} from "@/features/room/lib/roomV2";
import {
  createRoomV2Client,
  type RoomV2Client,
} from "@/features/room/lib/roomV2Client";
import { isStandaloneRoomPage } from "@/features/room/store/roomStore";
import { usePreferencesStore } from "@/features/settings/preferences";
import { isTauri } from "@tauri-apps/api/core";
import { create } from "zustand";

let activeClient: RoomV2Client | null = null;
let initEpoch = 0;

export type RoomV2AuthMode = "cookie" | "device" | null;

type RoomV2StoreState = {
  initialized: boolean;
  supported: boolean;
  authMode: RoomV2AuthMode;
  features: RoomV2Feature[];
  principal: PrincipalV2 | null;
  syncedAfter: number | null;
  projection: RoomV2Projection;
  telemetry: AgentTelemetryView[];
  lastResponse: RoomV2WriteResponse | null;
  lastError: string | null;
  init: (roomId: string) => Promise<boolean>;
  sync: () => void;
  refreshTelemetry: () => Promise<AgentTelemetryView[]>;
  recommendSchedule: (
    taskId: string,
  ) => Promise<ScheduleRecommendationView | null>;
  dispatch: (command: RoomV2Command) => Promise<RoomV2WriteResponse | null>;
  ingestEvents: (events: RoomV2Event[]) => void;
  reset: (roomId?: string) => void;
};

function defaultBaseUrl(configuredHub: string): string {
  if (configuredHub.trim()) return configuredHub.trim();
  if (typeof window !== "undefined" && window.location?.origin) {
    return window.location.origin;
  }
  return "";
}

function isBrowserSameOrigin(baseUrl: string): boolean {
  if (isTauri()) return false;
  if (typeof window === "undefined" || !window.location?.origin) return false;
  const normalizedBase = normalizeHubUrl(baseUrl);
  const normalizedOrigin = normalizeHubUrl(window.location.origin);
  return Boolean(normalizedBase && normalizedBase === normalizedOrigin);
}

export const useRoomV2Store = create<RoomV2StoreState>((set, get) => ({
  initialized: false,
  supported: false,
  authMode: null,
  features: [],
  principal: null,
  syncedAfter: null,
  projection: createRoomV2Projection("main"),
  telemetry: [],
  lastResponse: null,
  lastError: null,

  init: async (roomId: string) => {
    const targetRoom = roomId || "main";
    if (get().initialized && get().projection.room_id === targetRoom) {
      return get().supported;
    }

    const epoch = ++initEpoch;
    activeClient?.close();
    activeClient = null;

    set({
      initialized: true,
      supported: false,
      authMode: null,
      features: [],
      principal: null,
      syncedAfter: null,
      projection: createRoomV2Projection(targetRoom),
      lastError: null,
    });

    const standalone = isStandaloneRoomPage();
    if (!standalone) {
      await usePreferencesStore.getState().init();
      if (epoch !== initEpoch) return false;
    }

    const configuredHub = standalone
      ? ""
      : usePreferencesStore.getState().roomHubUrl.trim();
    const baseUrl = defaultBaseUrl(configuredHub);
    if (!baseUrl) return false;

    const browserSameOrigin = isBrowserSameOrigin(baseUrl);
    let token = "";
    let allowEmptyToken = false;
    let authMode: RoomV2AuthMode = null;

    if (browserSameOrigin) {
      allowEmptyToken = true;
      authMode = "cookie";
    } else if (configuredHub) {
      const deviceToken = (await getRoomToken()) ?? "";
      if (epoch !== initEpoch) return false;
      if (!deviceToken) return false;
      token = deviceToken;
      authMode = "device";
    } else {
      return false;
    }

    let caPem: string | undefined;
    if (isTauri()) {
      try {
        caPem = (await roomLoadTrustedCa(baseUrl)) ?? undefined;
      } catch {
        caPem = undefined;
      }
    }
    if (epoch !== initEpoch) return false;

    const client = createRoomV2Client(baseUrl, targetRoom, token, {
      allowEmptyToken,
      caPem,
    });
    client.onEvent((event) => {
      if (event.room_id === get().projection.room_id) {
        get().ingestEvents([event]);
      }
    });
    client.onSynced((after) => {
      set({ syncedAfter: after });
    });

    const hello = await client.connect();
    if (epoch !== initEpoch) {
      client.close();
      return false;
    }

    if (!hello.supported) {
      client.close();
      set({
        authMode: null,
        lastError:
          hello.error ??
          "Room tasks and decisions are unavailable on this Hub.",
      });
      return false;
    }

    activeClient = client;
    set({
      supported: true,
      authMode,
      features: hello.features,
      principal: hello.principal,
      lastError: null,
    });
    client.sync(get().projection.lastSeq);
    return true;
  },

  sync: () => {
    if (!get().supported || !activeClient) return;
    activeClient.sync(get().projection.lastSeq);
  },

  refreshTelemetry: async () => {
    if (get().authMode === "cookie" && typeof fetch === "function") {
      try {
        const res = await fetch("/api/room/telemetry", {
          credentials: "same-origin",
        });
        if (res.ok) {
          const body = (await res.json()) as {
            telemetry?: AgentTelemetryView[];
          };
          const list = Array.isArray(body.telemetry) ? body.telemetry : [];
          set({ telemetry: list });
          return list;
        }
      } catch {
        // Fall through to room.v2 WebSocket telemetry query.
      }
    }
    if (!get().supported || !activeClient) return get().telemetry;
    try {
      const list = await activeClient.listTelemetry();
      set({ telemetry: list });
      return list;
    } catch {
      return get().telemetry;
    }
  },

  recommendSchedule: async (taskId: string) => {
    if (get().authMode === "cookie" && typeof fetch === "function") {
      try {
        const res = await fetch(
          `/api/room/schedule?task_id=${encodeURIComponent(taskId)}`,
          { credentials: "same-origin" },
        );
        if (res.ok) {
          return (await res.json()) as ScheduleRecommendationView;
        }
      } catch {
        // Fall through to room.v2 WebSocket query.
      }
    }
    if (!get().supported || !activeClient) return null;
    try {
      return await activeClient.recommendSchedule(taskId);
    } catch {
      return null;
    }
  },

  dispatch: async (command: RoomV2Command) => {
    if (!get().supported || !activeClient) {
      set({ lastError: "Room tasks and decisions are not connected." });
      return null;
    }
    try {
      const response = await activeClient.sendCommand(command);
      set({ lastResponse: response, lastError: null });
      if (
        response.result === "version_conflict" ||
        response.result === "revision_conflict" ||
        response.result === "already_resolved"
      ) {
        activeClient.sync(get().projection.lastSeq);
      }
      return response;
    } catch (e) {
      set({ lastError: (e as Error).message });
      return null;
    }
  },

  ingestEvents: (events: RoomV2Event[]) => {
    set((state) => {
      let next = state.projection;
      for (const ev of events) {
        next = applyRoomV2Event(next, ev);
      }
      return { projection: next };
    });
  },

  reset: (roomId = "main") => {
    initEpoch += 1;
    activeClient?.close();
    activeClient = null;
    set({
      initialized: false,
      supported: false,
      authMode: null,
      features: [],
      principal: null,
      syncedAfter: null,
      projection: createRoomV2Projection(roomId),
      telemetry: [],
      lastResponse: null,
      lastError: null,
    });
  },
}));
