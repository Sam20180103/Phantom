export type VoiceSpaceInput = {
  slot: string;
  label: string;
  aliases?: string[];
  spaceId: string;
};

export type VoiceTabInput = {
  idx: number;
  kind: string;
  name: string;
  busy: boolean;
  tabId: number;
};

export type VoiceStatePayload = {
  active_space: string;
  prev_space: string;
  spaces: Array<{ slot: string; label: string; aliases: string[] }>;
  tabs: Array<{ idx: number; kind: string; name: string; busy: boolean }>;
  active_tab: number;
  prev_tab?: number;
  device: "mobile" | "desktop";
};

export type VoiceAction = {
  type: string;
  slot?: string;
  label?: string;
  tab_idx?: number;
  name?: string;
  id?: string;
  bytes_hex?: string;
  ui_action?: string;
  cmd?: string;
  preview_cmd?: string;
  text?: string;
  risk?: string;
};

export type VoiceActResponse = {
  event_id: string;
  mode: "execute" | "confirm" | "fill_only" | "ignore" | "reject";
  reason: string;
  risk: string;
  voice_tier: string;
  transcript: string;
  intent: string;
  prob: number;
  action: VoiceAction;
  timings_ms: {
    audio: number;
    intent: number;
    target: number;
    total: number;
  };
};

export async function postVoiceAct(
  audio: Blob,
  state: VoiceStatePayload,
): Promise<VoiceActResponse> {
  const form = new FormData();
  const ext = audio.type.includes("mp4")
    ? "m4a"
    : audio.type.includes("ogg")
      ? "ogg"
      : "webm";
  form.append("audio", audio, `ptt.${ext}`);
  form.append("state_json", JSON.stringify(state));

  const res = await fetch("/v1/voice/act", {
    method: "POST",
    body: form,
    credentials: "same-origin",
  });
  const data = (await res.json().catch(() => ({}))) as VoiceActResponse & {
    error?: string;
    detail?: string;
  };
  if (!res.ok) {
    throw new Error(data.error || data.detail || `HTTP ${res.status}`);
  }
  return data;
}

export function postVoiceFeedback(
  eventId: string,
  feedback: "accepted" | "rejected" | "undo",
): void {
  void fetch("/v1/voice/feedback", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    credentials: "same-origin",
    body: JSON.stringify({ event_id: eventId, feedback }),
  }).catch(() => {});
}

export function decodeHexBytes(hex: string): string {
  const clean = hex.trim();
  if (!clean || clean.length % 2 !== 0) return "";
  const bytes = new Uint8Array(clean.length / 2);
  for (let i = 0; i < clean.length; i += 2) {
    bytes[i / 2] = Number.parseInt(clean.slice(i, i + 2), 16);
  }
  return new TextDecoder().decode(bytes);
}
