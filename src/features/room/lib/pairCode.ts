export type PairCodePayload = {
  url: string;
  code: string;
  caSha256?: string;
};

export type PeerPairCodePayload = {
  url: string;
  code: string;
  caSha256?: string;
  tlsSha256?: string;
  peerName?: string;
};

export type PairCodeParseResult =
  | { ok: true; data: PairCodePayload }
  | { ok: false; error: string };

export type PeerPairCodeParseResult =
  | { ok: true; data: PeerPairCodePayload }
  | { ok: false; error: string };

export const PAIR_PREFIX = "phantom-pair://";
export const PEER_PAIR_PREFIX = "phantom-peer://";

export function normalizeHubUrl(raw: string): string {
  const trimmed = raw.trim().replace(/\/+$/, "");
  if (!trimmed) return "";
  return /^[a-z]+:\/\//i.test(trimmed) ? trimmed : `https://${trimmed}`;
}

function encodeBase64Url(text: string): string {
  const bytes = new TextEncoder().encode(text);
  let binary = "";
  for (let i = 0; i < bytes.length; i++) {
    binary += String.fromCharCode(bytes[i]);
  }
  return btoa(binary).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
}

function decodeBase64Url(input: string): string {
  const normalized = input.replace(/-/g, "+").replace(/_/g, "/");
  const padLen = (4 - (normalized.length % 4)) % 4;
  const padded = normalized + "=".repeat(padLen);
  const binary = atob(padded);
  const bytes = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i++) {
    bytes[i] = binary.charCodeAt(i);
  }
  return new TextDecoder().decode(bytes);
}

export function formatPairString(payload: PairCodePayload): string {
  const body: PairCodePayload = {
    url: normalizeHubUrl(payload.url),
    code: payload.code.trim(),
  };
  if (payload.caSha256?.trim()) {
    body.caSha256 = payload.caSha256.trim();
  }
  return `${PAIR_PREFIX}${encodeBase64Url(JSON.stringify(body))}`;
}

export function formatPeerPairString(payload: PeerPairCodePayload): string {
  const body: PeerPairCodePayload = {
    url: normalizeHubUrl(payload.url),
    code: payload.code.trim(),
  };
  if (payload.caSha256?.trim()) body.caSha256 = payload.caSha256.trim();
  if (payload.tlsSha256?.trim()) body.tlsSha256 = payload.tlsSha256.trim();
  if (payload.peerName?.trim()) body.peerName = payload.peerName.trim();
  return `${PEER_PAIR_PREFIX}${encodeBase64Url(JSON.stringify(body))}`;
}

function decodePairObject(
  encoded: string,
): { ok: true; record: Record<string, unknown> } | { ok: false; error: string } {
  if (!encoded) {
    return { ok: false, error: "Pairing string payload is empty." };
  }
  let parsed: unknown;
  try {
    const json = decodeBase64Url(encoded);
    parsed = JSON.parse(json);
  } catch {
    return { ok: false, error: "Invalid pairing string encoding." };
  }
  if (!parsed || typeof parsed !== "object") {
    return { ok: false, error: "Pairing string payload must be a JSON object." };
  }
  return { ok: true, record: parsed as Record<string, unknown> };
}

export function parsePairString(raw: string): PairCodeParseResult {
  const trimmed = raw.trim();
  if (!trimmed) {
    return { ok: false, error: "Paste a phantom-pair:// pairing string." };
  }
  if (trimmed.startsWith(PEER_PAIR_PREFIX)) {
    return {
      ok: false,
      error:
        "This is a Peer Server pair code (phantom-peer://). Paste it under Peer Node in Settings instead.",
    };
  }
  if (!trimmed.startsWith(PAIR_PREFIX)) {
    return {
      ok: false,
      error: "Pairing string must start with phantom-pair://",
    };
  }
  const decoded = decodePairObject(trimmed.slice(PAIR_PREFIX.length).trim());
  if (!decoded.ok) return decoded;
  const { record } = decoded;
  const rawUrl = typeof record.url === "string" ? normalizeHubUrl(record.url) : "";
  const code = typeof record.code === "string" ? record.code.trim() : "";
  const caSha256 =
    typeof record.caSha256 === "string" && record.caSha256.trim()
      ? record.caSha256.trim()
      : undefined;

  if (!rawUrl) {
    return { ok: false, error: "Pairing string is missing a valid Hub URL." };
  }
  if (!code) {
    return { ok: false, error: "Pairing string is missing a pair code." };
  }
  return { ok: true, data: { url: rawUrl, code, caSha256 } };
}

export function parsePeerPairString(raw: string): PeerPairCodeParseResult {
  const trimmed = raw.trim();
  if (!trimmed) {
    return { ok: false, error: "Paste a phantom-peer:// peer pair string." };
  }
  if (trimmed.startsWith(PAIR_PREFIX)) {
    return {
      ok: false,
      error:
        "This is a device pair code (phantom-pair://). Generate a Peer Pair Code on the Hub instead.",
    };
  }
  if (!trimmed.startsWith(PEER_PAIR_PREFIX)) {
    return {
      ok: false,
      error: "Peer pair string must start with phantom-peer://",
    };
  }
  const decoded = decodePairObject(
    trimmed.slice(PEER_PAIR_PREFIX.length).trim(),
  );
  if (!decoded.ok) return decoded;
  const { record } = decoded;
  const rawUrl = typeof record.url === "string" ? normalizeHubUrl(record.url) : "";
  const code = typeof record.code === "string" ? record.code.trim() : "";
  const caSha256 =
    typeof record.caSha256 === "string" && record.caSha256.trim()
      ? record.caSha256.trim()
      : undefined;
  const tlsSha256 =
    typeof record.tlsSha256 === "string" && record.tlsSha256.trim()
      ? record.tlsSha256.trim()
      : undefined;
  const peerName =
    typeof record.peerName === "string" && record.peerName.trim()
      ? record.peerName.trim()
      : undefined;

  if (!rawUrl) {
    return { ok: false, error: "Peer pair string is missing a valid Hub URL." };
  }
  if (!code) {
    return { ok: false, error: "Peer pair string is missing a pair code." };
  }
  return {
    ok: true,
    data: { url: rawUrl, code, caSha256, tlsSha256, peerName },
  };
}

export function defaultDeviceName(): string {
  if (typeof navigator === "undefined") return "Phantom Desktop";
  const ua = navigator.userAgent || "";
  if (/Macintosh|Mac OS X/i.test(ua)) return "Mac-Phantom";
  if (/Windows/i.test(ua)) return "Windows-Phantom";
  if (/Linux/i.test(ua)) return "Linux-Phantom";
  return "Phantom-Device";
}

export function formatSystemCertCommands(caFile = "phantom-ca.pem"): {
  macos: string;
  linux: string;
  windows: string;
} {
  return {
    macos: `sudo security add-trusted-cert -d -r trustRoot -k /Library/Keychains/System.keychain ${caFile}`,
    linux: `sudo cp ${caFile} /usr/local/share/ca-certificates/phantom-ca.crt && sudo update-ca-certificates`,
    windows: `certutil -addstore -f "ROOT" ${caFile}`,
  };
}
