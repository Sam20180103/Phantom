import { invoke, isTauri } from "@tauri-apps/api/core";
import { getRoomToken } from "@/features/room/lib/credential";
import { normalizeHubUrl } from "@/features/room/lib/pairCode";

export type RoomProbeOk = {
  status: "ok";
  room: string | null;
  peer: string | null;
  v2Enabled: boolean;
  hasCa: boolean;
};

export type RoomProbeUntrustedCert = {
  status: "untrusted_cert";
  sha256: string;
  subject: string;
  issuer: string;
  pem: string;
};

export type RoomProbeUnreachable = {
  status: "unreachable";
  reason: string;
};

export type RoomProbeHttpError = {
  status: "http_error";
  httpStatus: number;
  reason: string;
};

export type RoomProbeResult =
  | RoomProbeOk
  | RoomProbeUntrustedCert
  | RoomProbeUnreachable
  | RoomProbeHttpError;

export type RoomPairResult = {
  deviceId: string;
  deviceToken: string;
  user: string;
  role: string;
  room: string;
  v2Enabled: boolean;
  caPem?: string;
};

export type RoomInfoResponse = {
  room: string;
  peer: string;
  v2Enabled: boolean;
  hasCa: boolean;
};

export type AuthMeResponse = {
  authenticated: boolean;
  userId?: string;
  username?: string;
  displayName?: string;
  role?: "admin" | "member" | "room-only" | string;
  authType?: string;
};

export type PairCodeResponse = {
  code: string;
  expiresAt: string | number;
  pairString: string;
  caSha256?: string;
};

export type PeerPairCodeResponse = {
  code: string;
  expiresAt: string | number;
  pairString: string;
  caSha256?: string;
  peerName?: string;
};

export type RoomPeer = {
  id: string;
  ownerUserId: string;
  owner: string;
  peerName: string;
  online: boolean;
  agentCount: number;
  createdAt: string | number;
  lastSeenAt?: string | number | null;
};

export type PeerLinkStatus = {
  mode: "hub" | "peer";
  connected: boolean;
  peerId?: string;
  peerName: string;
  owner?: string;
  hubUrl?: string;
  room: string;
  lastError?: string;
};

export type RoomDevice = {
  id: string;
  deviceName: string;
  owner?: string;
  createdAt: string | number;
  lastSeenAt?: string | number | null;
  revokedAt?: string | number | null;
};

export type HubUserRole = "admin" | "member" | "room-only";

export type HubUser = {
  id: string;
  username: string;
  displayName: string;
  role: HubUserRole | string;
  disabled: boolean;
  createdAt: string | number;
};

export type HubInvite = {
  id?: string;
  code?: string;
  inviteUrl?: string;
  role: HubUserRole | string;
  createdBy?: string;
  expiresAt: string | number;
  usedBy?: string | null;
  usedAt?: string | number | null;
};

export type RoomSessionMeta = {
  hubUrl: string;
  deviceId?: string;
  user?: string;
  role?: string;
  room?: string;
};

const SESSION_META_KEY = "phantom-room-session-meta";

export function getRoomSessionMeta(): RoomSessionMeta | null {
  if (typeof window === "undefined") return null;
  try {
    const raw = window.localStorage.getItem(SESSION_META_KEY);
    if (!raw) return null;
    const parsed = JSON.parse(raw) as RoomSessionMeta;
    return parsed && typeof parsed.hubUrl === "string" ? parsed : null;
  } catch {
    return null;
  }
}

export function setRoomSessionMeta(meta: RoomSessionMeta): void {
  if (typeof window === "undefined") return;
  try {
    window.localStorage.setItem(SESSION_META_KEY, JSON.stringify(meta));
  } catch {
    // ignore storage failures
  }
}

export function clearRoomSessionMeta(): void {
  if (typeof window === "undefined") return;
  try {
    window.localStorage.removeItem(SESSION_META_KEY);
  } catch {
    // ignore storage failures
  }
}

export function describeProbeError(
  result: RoomProbeUnreachable | RoomProbeHttpError,
): string {
  if (result.status === "unreachable") {
    return `Unable to reach Hub: ${result.reason}. Check the server address, port, and network connectivity.`;
  }
  return `Hub responded with HTTP ${result.httpStatus}: ${result.reason}`;
}

export async function roomProbe(
  url: string,
  caPem?: string,
): Promise<RoomProbeResult> {
  const normalized = normalizeHubUrl(url);
  return invoke<RoomProbeResult>("room_probe", {
    url: normalized,
    caPem: caPem?.trim() ? caPem.trim() : null,
  });
}

export async function roomSaveTrustedCa(
  url: string,
  caPem: string,
): Promise<string> {
  return invoke<string>("room_save_trusted_ca", {
    url: normalizeHubUrl(url),
    caPem: caPem.trim(),
  });
}

export async function roomLoadTrustedCa(url: string): Promise<string | null> {
  return invoke<string | null>("room_load_trusted_ca", {
    url: normalizeHubUrl(url),
  });
}

export async function roomPairDesktop(params: {
  url: string;
  username?: string;
  password?: string;
  pairCode?: string;
  deviceName: string;
  trustedCaPem?: string;
}): Promise<RoomPairResult> {
  return invoke<RoomPairResult>("room_pair", {
    url: normalizeHubUrl(params.url),
    username: params.username?.trim() || null,
    password: params.password ?? null,
    pairCode: params.pairCode?.trim() || null,
    deviceName: params.deviceName.trim() || "Phantom Desktop",
    trustedCaPem: params.trustedCaPem?.trim() || null,
  });
}

export async function roomWsConnect(params: {
  channel: "v1" | "v2";
  url: string;
  protocol?: string;
  token?: string;
  caPem?: string;
}): Promise<void> {
  await invoke("room_ws_connect", {
    channel: params.channel,
    url: params.url,
    protocol: params.protocol ?? null,
    token: params.token ?? null,
    caPem: params.caPem ?? null,
  });
}

export async function roomWsSend(
  channel: "v1" | "v2",
  text: string,
): Promise<void> {
  await invoke("room_ws_send", { channel, text });
}

export async function roomWsClose(channel: "v1" | "v2"): Promise<void> {
  await invoke("room_ws_close", { channel });
}

export type RoomHttpResponse = {
  status: number;
  body: string;
};

export async function roomHttpRequest(params: {
  url: string;
  method?: string;
  headers?: Record<string, string>;
  body?: string;
}): Promise<RoomHttpResponse> {
  return invoke<RoomHttpResponse>("room_http_request", {
    url: params.url,
    method: params.method ?? "GET",
    headers: params.headers ?? null,
    body: params.body ?? null,
  });
}

export function resolveHubHttpBase(configuredHub?: string | null): string {
  const trimmed = configuredHub?.trim() ?? "";
  if (trimmed) return normalizeHubUrl(trimmed);
  if (!isTauri() && typeof window !== "undefined" && window.location?.origin) {
    return window.location.origin;
  }
  return "";
}

async function buildApiHeaders(
  baseUrl: string,
  extra?: Record<string, string>,
): Promise<Record<string, string>> {
  const headers: Record<string, string> = {
    Accept: "application/json",
    ...extra,
  };
  const sameOrigin =
    !isTauri() &&
    typeof window !== "undefined" &&
    (!baseUrl || baseUrl === window.location.origin);
  if (!sameOrigin) {
    const token = await getRoomToken();
    if (token) {
      headers.Authorization = `Bearer ${token}`;
    }
  }
  return headers;
}

function extractErrorDetail(status: number, text: string): string {
  const trimmed = text.trim();
  if (!trimmed) return `HTTP ${status}`;
  try {
    const json = JSON.parse(trimmed) as { error?: string; message?: string };
    const message = json.error?.trim() || json.message?.trim();
    if (message) return message;
  } catch {
    // Fall through to plain-text / HTML sanitization.
  }
  if (/^(?:<!doctype\s+html\b|<html\b|<head\b|<body\b)/i.test(trimmed)) {
    if (status === 404) {
      return "Endpoint not available on this Hub. Restart or upgrade phantom-server.";
    }
    return "Hub returned an HTML error page instead of JSON.";
  }
  const singleLine = trimmed.replace(/\s+/g, " ");
  return singleLine.length > 240
    ? `${singleLine.slice(0, 237)}...`
    : singleLine;
}

function formatHttpError(status: number, detail: string): string {
  return detail === `HTTP ${status}` ? detail : `${detail} (HTTP ${status})`;
}

async function parseErrorText(res: Response): Promise<string> {
  try {
    const text = await res.text();
    return extractErrorDetail(res.status, text);
  } catch {
    return `HTTP ${res.status}`;
  }
}

export async function hubApiFetch<T>(
  path: string,
  options: {
    baseUrl?: string | null;
    method?: string;
    body?: unknown;
    includeAuth?: boolean;
  } = {},
): Promise<T> {
  const base = resolveHubHttpBase(options.baseUrl);
  const url = base ? `${base}${path}` : path;
  const method = options.method ?? "GET";
  const headers: Record<string, string> =
    options.includeAuth === false
      ? { Accept: "application/json" }
      : await buildApiHeaders(base);

  let serializedBody: string | undefined;
  if (options.body !== undefined) {
    headers["Content-Type"] = "application/json";
    serializedBody = JSON.stringify(options.body);
  }

  if (isTauri()) {
    if (!base) {
      throw new Error("No Phantom Hub URL is configured.");
    }
    const res = await roomHttpRequest({
      url,
      method,
      headers,
      body: serializedBody,
    });
    if (res.status < 200 || res.status >= 300) {
      const detail = extractErrorDetail(res.status, res.body);
      throw new Error(formatHttpError(res.status, detail));
    }
    if (res.status === 204 || !res.body.trim()) return undefined as T;
    return JSON.parse(res.body) as T;
  }

  const init: RequestInit = {
    method,
    headers,
    credentials: "same-origin",
  };
  if (serializedBody !== undefined) {
    init.body = serializedBody;
  }

  let res: Response;
  try {
    res = await fetch(url, init);
  } catch (e) {
    const msg = e instanceof Error ? e.message : String(e);
    throw new Error(`Network request to ${url} failed: ${msg}`);
  }
  if (!res.ok) {
    const detail = await parseErrorText(res);
    throw new Error(formatHttpError(res.status, detail));
  }
  if (res.status === 204) return undefined as T;
  return (await res.json()) as T;
}

export async function fetchHubCaPem(
  baseUrl?: string | null,
): Promise<string> {
  const base = resolveHubHttpBase(baseUrl);
  if (isTauri()) {
    if (!base) {
      throw new Error("No Phantom Hub URL is configured.");
    }
    const saved = await roomLoadTrustedCa(base).catch(() => null);
    if (saved) return saved;
    const res = await roomHttpRequest({
      url: `${base}/api/room/ca.pem`,
      method: "GET",
    });
    if (res.status < 200 || res.status >= 300) {
      throw new Error(
        `${extractErrorDetail(res.status, res.body)} (HTTP ${res.status})`,
      );
    }
    return res.body;
  }
  const url = base ? `${base}/api/room/ca.pem` : "/api/room/ca.pem";
  const res = await fetch(url, { credentials: "same-origin" });
  if (!res.ok) {
    const detail = await parseErrorText(res);
    throw new Error(formatHttpError(res.status, detail));
  }
  return res.text();
}

export async function pairOverHttp(params: {
  url: string;
  username?: string;
  password?: string;
  pairCode?: string;
  deviceName: string;
}): Promise<RoomPairResult> {
  return hubApiFetch<RoomPairResult>("/api/room/pair", {
    baseUrl: params.url,
    method: "POST",
    includeAuth: false,
    body: {
      username: params.username?.trim() || undefined,
      password: params.password || undefined,
      pairCode: params.pairCode?.trim() || undefined,
      deviceName: params.deviceName.trim() || "Phantom Web",
    },
  });
}

export async function fetchRoomInfo(
  baseUrl?: string | null,
): Promise<RoomInfoResponse> {
  return hubApiFetch<RoomInfoResponse>("/api/room/info", {
    baseUrl,
    includeAuth: false,
  });
}

export async function fetchAuthMe(
  baseUrl?: string | null,
): Promise<AuthMeResponse> {
  return hubApiFetch<AuthMeResponse>("/api/auth/me", { baseUrl });
}

export async function createPairCode(
  baseUrl?: string | null,
): Promise<PairCodeResponse> {
  return hubApiFetch<PairCodeResponse>("/api/room/pair-code", {
    baseUrl,
    method: "POST",
  });
}

export async function listDevices(
  baseUrl?: string | null,
): Promise<RoomDevice[]> {
  const data = await hubApiFetch<RoomDevice[] | { devices?: RoomDevice[] }>(
    "/api/room/devices",
    { baseUrl },
  );
  return Array.isArray(data) ? data : (data.devices ?? []);
}

export async function revokeDevice(
  deviceId: string,
  baseUrl?: string | null,
): Promise<void> {
  await hubApiFetch(`/api/room/devices/${encodeURIComponent(deviceId)}`, {
    baseUrl,
    method: "DELETE",
  });
}

export async function listUsers(baseUrl?: string | null): Promise<HubUser[]> {
  const data = await hubApiFetch<HubUser[] | { users?: HubUser[] }>(
    "/api/users",
    { baseUrl },
  );
  return Array.isArray(data) ? data : (data.users ?? []);
}

export async function createUser(
  payload: {
    username: string;
    displayName?: string;
    password: string;
    role: HubUserRole;
  },
  baseUrl?: string | null,
): Promise<HubUser> {
  const data = await hubApiFetch<HubUser | { user: HubUser }>("/api/users", {
    baseUrl,
    method: "POST",
    body: {
      username: payload.username.trim(),
      displayName: payload.displayName?.trim() || undefined,
      password: payload.password,
      role: payload.role,
    },
  });
  return "user" in data && data.user ? data.user : (data as HubUser);
}

export async function createPeerPairCode(
  peerName?: string,
  baseUrl?: string | null,
): Promise<PeerPairCodeResponse> {
  return hubApiFetch<PeerPairCodeResponse>("/api/room/peer-pair-code", {
    baseUrl,
    method: "POST",
    body: peerName?.trim() ? { peerName: peerName.trim() } : {},
  });
}

export async function listPeers(baseUrl?: string | null): Promise<RoomPeer[]> {
  const data = await hubApiFetch<RoomPeer[] | { peers?: RoomPeer[] }>(
    "/api/room/peers",
    { baseUrl },
  );
  return Array.isArray(data) ? data : (data.peers ?? []);
}

export async function revokePeer(
  peerId: string,
  baseUrl?: string | null,
): Promise<void> {
  await hubApiFetch(`/api/room/peers/${encodeURIComponent(peerId)}`, {
    baseUrl,
    method: "DELETE",
  });
}

export async function fetchPeerStatus(): Promise<PeerLinkStatus> {
  return hubApiFetch<PeerLinkStatus>("/api/peer/status");
}

export async function joinPeerLive(
  pairString: string,
  peerName?: string,
): Promise<PeerLinkStatus> {
  return hubApiFetch<PeerLinkStatus>("/api/peer/join", {
    method: "POST",
    body: {
      pairString: pairString.trim(),
      peerName: peerName?.trim() || undefined,
    },
  });
}

export async function leavePeerLive(): Promise<PeerLinkStatus> {
  return hubApiFetch<PeerLinkStatus>("/api/peer/leave", {
    method: "POST",
  });
}

export async function updateUser(
  userId: string,
  patch: { role?: HubUserRole; disabled?: boolean; displayName?: string },
  baseUrl?: string | null,
): Promise<HubUser> {
  const data = await hubApiFetch<HubUser | { user: HubUser }>(
    `/api/users/${encodeURIComponent(userId)}`,
    {
      baseUrl,
      method: "PATCH",
      body: patch,
    },
  );
  return "user" in data && data.user ? data.user : (data as HubUser);
}

export async function listInvites(
  baseUrl?: string | null,
): Promise<HubInvite[]> {
  const data = await hubApiFetch<HubInvite[] | { invites?: HubInvite[] }>(
    "/api/invites",
    { baseUrl },
  );
  return Array.isArray(data) ? data : (data.invites ?? []);
}

export async function createInvite(
  role: HubUserRole,
  baseUrl?: string | null,
): Promise<HubInvite> {
  const data = await hubApiFetch<
    HubInvite | { invite: HubInvite; code?: string; inviteUrl?: string }
  >("/api/invites", {
    baseUrl,
    method: "POST",
    body: { role },
  });
  if ("invite" in data && data.invite) {
    return {
      ...data.invite,
      code: data.code ?? data.invite.code,
      inviteUrl: data.inviteUrl ?? data.invite.inviteUrl,
    };
  }
  return data as HubInvite;
}
