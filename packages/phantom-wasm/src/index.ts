export type AiStreamPacketKind = "headers" | "body" | "end" | "error";

export interface AiStreamPacket {
  readonly reqId: number;
  readonly kind: AiStreamPacketKind;
  readonly payload: Uint8Array;
}

export type Osc133Event =
  | { readonly marker: "prompt_start" }
  | { readonly marker: "prompt_end" }
  | { readonly marker: "command_start"; readonly command: string | null }
  | { readonly marker: "command_end"; readonly exitCode: number | null };

export type Osc777AgentKind = "working" | "attention" | "finished";

export interface Osc777AgentEvent {
  readonly agent: string;
  readonly event: Osc777AgentKind;
}

export interface FuzzyScoreHit {
  readonly index: number;
  readonly score: number;
}

export interface PhantomWasmExports {
  default?: () => Promise<unknown>;
  protocol_version(): string;
  decode_ai_stream_packet(frame: Uint8Array): string;
  decode_pty_frames(body: Uint8Array): string;
  parse_osc7_cwd(uri: string, isWindows: boolean): string | undefined;
  validate_osc52(payload: string): string | undefined;
  parse_osc133(payload: string): string | undefined;
  parse_osc777_agent(payload: string): string | undefined;
  normalize_path(input: string): string;
  is_secret_path(input: string): boolean;
  is_write_blocked(input: string): boolean;
  fuzzy_score_paths(query: string, pathsJson: string, limit: number): string;
}

export interface PhantomKernel {
  readonly backend: "wasm" | "fallback";
  protocolVersion(): string;
  decodeAiStreamPacket(frame: Uint8Array): AiStreamPacket;
  parseOsc7Cwd(uri: string, isWindows?: boolean): string | null;
  validateOsc52(payload: string): string | null;
  parseOsc133(payload: string): Osc133Event | null;
  parseOsc777Agent(payload: string): Osc777AgentEvent | null;
  normalizePath(input: string): string;
  isSecretPath(input: string): boolean;
  isWriteBlocked(input: string): boolean;
  fuzzyScorePaths(
    query: string,
    paths: readonly string[],
    limit: number,
  ): FuzzyScoreHit[];
}

interface RawAiStreamPacket {
  req_id: number;
  kind: AiStreamPacketKind;
  payload: number[];
}

type RawOsc133Event =
  | { marker: "prompt_start" }
  | { marker: "prompt_end" }
  | { marker: "command_start"; command: string | null }
  | { marker: "command_end"; exit_code: number | null };

const PROTOCOL_VERSION = "1.0.0";
const TAG_AI_STREAM = 0x04;
const AI_STREAM_HEADER_LEN = 10;
const AI_STREAM_MAX_CHUNK_BYTES = 64 * 1024;
const MAX_OSC52_CLIPBOARD_BYTES = 1024 * 1024;
const DEFAULT_KNOWN_AGENTS = new Set([
  "claude",
  "codex",
  "gemini",
  "agy",
  "pi",
  "opencode",
  "grok",
]);
const SECRET_BASENAME_PATTERNS: readonly RegExp[] = [
  /^\.env(\..+)?(?:[.\s:]|$)/i,
  /^.*\.(pem|key|p12|pfx|asc|gpg|keystore|jks)(?:[.\s:]|$)/i,
  /^id_(rsa|dsa|ecdsa|ed25519)([._-].*)?(?:[.\s:]|$)/i,
  /^(known_hosts|authorized_keys|htpasswd|\.netrc|_netrc|credentials|\.pgpass|\.npmrc|\.pypirc)(?:[.\s:]|$)/i,
  /^secrets?\.(json|ya?ml|toml|env)(?:[.\s:]|$)/i,
  /^service[-_]?account.*\.json(?:[.\s:]|$)/i,
];
const PROTECTED_DIRS: readonly string[] = [
  "/.ssh",
  "/.gnupg",
  "/.aws",
  "/.azure",
  "/.kube",
  "/.docker",
  "/.config/gh",
  "/.config/git",
  "/.config/gcloud",
  "/.config/op",
  "/.git",
  "/.terraform.d",
  "/.local/share/keyrings",
  "/library/keychains",
  "/library/cookies",
  "/etc",
  "/private/etc",
  "/proc",
  "/sys",
  "/var/db",
  "/var/root",
  "/private/var/db",
  "/private/var/root",
  "/appdata/roaming/microsoft/credentials",
  "/appdata/local/microsoft/credentials",
  "/appdata/roaming/gcloud",
];
const WRITE_DENY_PREFIXES: readonly string[] = [
  "/etc/",
  "/var/db/",
  "/var/root/",
  "/system/",
  "/library/keychains/",
  "/library/launchagents/",
  "/library/launchdaemons/",
  "/private/etc/",
  "/private/var/db/",
  "/usr/bin/",
  "/usr/sbin/",
  "/usr/local/bin/",
  "/bin/",
  "/sbin/",
  "/boot/",
  "/windows/",
  "/program files/",
  "/program files (x86)/",
  "/programdata/",
];
const utf8Decoder = new TextDecoder("utf-8", { fatal: true });

export function createPhantomKernel(exports: PhantomWasmExports): PhantomKernel {
  return {
    backend: "wasm",
    protocolVersion: () => exports.protocol_version(),
    decodeAiStreamPacket(frame: Uint8Array): AiStreamPacket {
      const parsed = JSON.parse(
        exports.decode_ai_stream_packet(frame),
      ) as RawAiStreamPacket;
      return {
        reqId: parsed.req_id,
        kind: parsed.kind,
        payload: new Uint8Array(parsed.payload),
      };
    },
    parseOsc7Cwd(uri: string, isWindows = false): string | null {
      return exports.parse_osc7_cwd(uri, isWindows) ?? null;
    },
    validateOsc52(payload: string): string | null {
      return exports.validate_osc52(payload) ?? null;
    },
    parseOsc133(payload: string): Osc133Event | null {
      const raw = exports.parse_osc133(payload);
      if (raw === undefined) return null;
      const parsed = JSON.parse(raw) as RawOsc133Event;
      if (parsed.marker === "command_end") {
        return { marker: "command_end", exitCode: parsed.exit_code };
      }
      return parsed;
    },
    parseOsc777Agent(payload: string): Osc777AgentEvent | null {
      const raw = exports.parse_osc777_agent(payload);
      if (raw === undefined) return null;
      return JSON.parse(raw) as Osc777AgentEvent;
    },
    normalizePath: (input: string) => exports.normalize_path(input),
    isSecretPath: (input: string) => exports.is_secret_path(input),
    isWriteBlocked: (input: string) => exports.is_write_blocked(input),
    fuzzyScorePaths(
      query: string,
      paths: readonly string[],
      limit: number,
    ): FuzzyScoreHit[] {
      const raw = exports.fuzzy_score_paths(
        query,
        JSON.stringify(paths),
        limit,
      );
      return JSON.parse(raw) as FuzzyScoreHit[];
    },
  };
}

export function createFallbackKernel(): PhantomKernel {
  return {
    backend: "fallback",
    protocolVersion: () => PROTOCOL_VERSION,
    decodeAiStreamPacket: decodeAiStreamPacketFallback,
    parseOsc7Cwd: parseOsc7CwdFallback,
    validateOsc52: validateOsc52Fallback,
    parseOsc133: parseOsc133Fallback,
    parseOsc777Agent: parseOsc777AgentFallback,
    normalizePath: normalizePathFallback,
    isSecretPath: isSecretPathFallback,
    isWriteBlocked: isWriteBlockedFallback,
    fuzzyScorePaths: fuzzyScorePathsFallback,
  };
}

async function defaultWasmLoader(): Promise<PhantomWasmExports | null> {
  // Computed specifier keeps Vite from failing static resolution when pkg/ is not built.
  const specifier = ["..", "pkg", "phantom_wasm.js"].join("/");
  try {
    const mod = (await import(
      /* @vite-ignore */ specifier
    )) as PhantomWasmExports;
    if (typeof mod.default === "function") {
      await mod.default();
    }
    return mod;
  } catch {
    return null;
  }
}

export async function loadPhantomWasm(
  loader: () => Promise<PhantomWasmExports | null> = defaultWasmLoader,
): Promise<PhantomKernel> {
  try {
    const mod = await loader();
    if (mod && typeof mod.decode_ai_stream_packet === "function") {
      return createPhantomKernel(mod);
    }
  } catch {
    // Fall back to the pure TypeScript kernel when WASM bindings are unavailable.
  }
  return createFallbackKernel();
}

function decodeAiStreamPacketFallback(frame: Uint8Array): AiStreamPacket {
  if (frame.byteLength === 0) throw new Error("frame is shorter than expected");
  if (frame[0] !== TAG_AI_STREAM) throw new Error("unexpected binary frame tag");
  if (frame.byteLength < AI_STREAM_HEADER_LEN) {
    throw new Error("frame is shorter than expected");
  }
  const view = new DataView(frame.buffer, frame.byteOffset, frame.byteLength);
  const reqId = Number(view.getBigUint64(1, true));
  const kindByte = frame[9];
  const payload = frame.slice(AI_STREAM_HEADER_LEN);
  let kind: AiStreamPacketKind;
  switch (kindByte) {
    case 0:
      kind = "headers";
      utf8Decoder.decode(payload);
      break;
    case 1:
      kind = "body";
      if (payload.byteLength === 0) throw new Error("data frame carries no bytes");
      if (payload.byteLength > AI_STREAM_MAX_CHUNK_BYTES) {
        throw new Error("payload exceeds wire limit");
      }
      break;
    case 2:
      kind = "end";
      if (payload.byteLength !== 0) {
        throw new Error("payload length does not match frame format");
      }
      break;
    case 3:
      kind = "error";
      utf8Decoder.decode(payload);
      break;
    default:
      throw new Error("unknown frame kind");
  }
  return { reqId, kind, payload };
}

function parseOsc7CwdFallback(uri: string, isWindows = false): string | null {
  const match = uri.match(/^file:\/\/[^/]*(\/.*)$/);
  if (!match) return null;
  let path = match[1];
  try {
    path = decodeURIComponent(path);
  } catch {
    // Keep raw path if percent-encoding is malformed.
  }
  if (path.includes("\0")) return null;
  if (/^\/[A-Za-z]:/.test(path)) {
    path = path.slice(1);
  } else if (isWindows) {
    const drive = path.match(/^\/([A-Za-z])(\/.*)?$/);
    if (drive) path = `${drive[1].toUpperCase()}:${drive[2] ?? "/"}`;
  }
  return path;
}

function validateOsc52Fallback(data: string): string | null {
  const sep = data.indexOf(";");
  if (sep < 0) return null;
  const selection = data.slice(0, sep) || "c";
  if (!selection.includes("c")) return null;
  const encoded = data.slice(sep + 1);
  if (!encoded || encoded === "?") return null;
  if (encoded.length > Math.ceil((MAX_OSC52_CLIPBOARD_BYTES * 4) / 3) + 4) {
    return null;
  }
  const compact = encoded.replace(/\s/g, "");
  if (
    compact.length === 0 ||
    compact.length % 4 !== 0 ||
    !/^[A-Za-z0-9+/]*={0,2}$/.test(compact)
  ) {
    return null;
  }
  try {
    const raw = atob(compact);
    const bytes = new Uint8Array(raw.length);
    for (let i = 0; i < raw.length; i += 1) {
      bytes[i] = raw.charCodeAt(i);
    }
    if (bytes.byteLength > MAX_OSC52_CLIPBOARD_BYTES) return null;
    return utf8Decoder.decode(bytes);
  } catch {
    return null;
  }
}

function parseOsc133Fallback(payload: string): Osc133Event | null {
  const body = payload.startsWith("133;") ? payload.slice(4) : payload;
  const sep = body.indexOf(";");
  const code = sep >= 0 ? body.slice(0, sep) : body;
  const rest = sep >= 0 ? body.slice(sep + 1) : null;
  switch (code) {
    case "A":
      return { marker: "prompt_start" };
    case "B":
      return { marker: "prompt_end" };
    case "C":
      return {
        marker: "command_start",
        command: rest && rest.length > 0 ? rest : null,
      };
    case "D": {
      if (!rest) return { marker: "command_end", exitCode: null };
      const first = rest.split(";")[0];
      if (!first) return { marker: "command_end", exitCode: null };
      if (!/^-?\d+$/.test(first)) return null;
      const exitCode = Number.parseInt(first, 10);
      if (!Number.isSafeInteger(exitCode)) return null;
      return { marker: "command_end", exitCode };
    }
    default:
      return null;
  }
}

function parseOsc777AgentFallback(payload: string): Osc777AgentEvent | null {
  const body = payload.startsWith("777;") ? payload.slice(4) : payload;
  const marker = "notify;Terax;";
  if (!body.startsWith(marker)) return null;
  const tail = body.slice(marker.length);
  const sep = tail.indexOf(";");
  let agent = "claude";
  let rawEvent = tail;
  if (sep >= 0) {
    agent = tail.slice(0, sep);
    rawEvent = tail.slice(sep + 1);
    if (!DEFAULT_KNOWN_AGENTS.has(agent)) return null;
  }
  if (
    rawEvent !== "working" &&
    rawEvent !== "attention" &&
    rawEvent !== "finished"
  ) {
    return null;
  }
  return { agent, event: rawEvent };
}

function normalizePathFallback(input: string): string {
  if (!input) return "";
  const replaced = input.replace(/\\/g, "/");
  let root = "";
  let isAbsolute = false;
  let remainder = replaced;

  if (replaced.startsWith("//?/") || replaced.startsWith("//./")) {
    const prefix = replaced.slice(0, 4);
    const after = replaced.slice(4);
    isAbsolute = true;
    const driveMatch = after.match(/^([A-Za-z]:)(.*)$/);
    if (driveMatch) {
      root = `${prefix}${driveMatch[1]}`;
      remainder = driveMatch[2];
    } else {
      root = prefix;
      remainder = after;
    }
  } else if (replaced.startsWith("//")) {
    const trimmed = replaced.replace(/^\/+/, "");
    const parts = trimmed.split("/");
    if (parts.length >= 2 && parts[0] && parts[1]) {
      root = `//${parts[0]}/${parts[1]}`;
      remainder = parts.slice(2).join("/");
      isAbsolute = true;
    } else {
      isAbsolute = true;
      remainder = trimmed;
    }
  } else if (/^[A-Za-z]:/.test(replaced)) {
    root = replaced.slice(0, 2);
    remainder = replaced.slice(2);
    isAbsolute = remainder.startsWith("/");
  } else if (replaced.startsWith("/")) {
    isAbsolute = true;
  }

  const segments: string[] = [];
  for (const seg of remainder.split("/")) {
    if (!seg || seg === ".") continue;
    if (seg === "..") {
      if (segments.length > 0 && segments[segments.length - 1] !== "..") {
        segments.pop();
      } else if (!isAbsolute) {
        segments.push("..");
      }
      continue;
    }
    segments.push(seg);
  }

  if (!root) {
    if (isAbsolute) return segments.length ? `/${segments.join("/")}` : "/";
    return segments.length ? segments.join("/") : ".";
  }
  if (segments.length === 0) {
    return root.endsWith(":") && isAbsolute ? `${root}/` : root;
  }
  if (root.endsWith("/")) return `${root}${segments.join("/")}`;
  if (root.endsWith(":") && !isAbsolute) return `${root}${segments.join("/")}`;
  return `${root}/${segments.join("/")}`;
}

function basenameFallback(input: string): string {
  const trimmed = input.replace(/[\\/]+$/, "");
  if (!trimmed) return "";
  const i = Math.max(trimmed.lastIndexOf("/"), trimmed.lastIndexOf("\\"));
  return i >= 0 ? trimmed.slice(i + 1) : trimmed;
}

function comparisonFormFallback(input: string): string {
  let s = input.replace(/\\/g, "/");
  s = s.replace(/^\/\/[?.]\//, "/");
  s = s.replace(/^\/unc\//i, "/");
  s = s.replace(/^\/?[A-Za-z]:/, "");
  const isAbsolute = s.startsWith("/");
  const segments: string[] = [];
  for (const rawSeg of s.split("/")) {
    const colon = rawSeg.indexOf(":");
    const noAds = colon >= 0 ? rawSeg.slice(0, colon) : rawSeg;
    const cleaned =
      noAds === "." || noAds === ".." ? noAds : noAds.replace(/[.\s]+$/, "");
    if (!cleaned || cleaned === ".") continue;
    if (cleaned === "..") {
      if (segments.length > 0 && segments[segments.length - 1] !== "..") {
        segments.pop();
      } else if (!isAbsolute) {
        segments.push("..");
      }
      continue;
    }
    segments.push(cleaned.toLowerCase());
  }
  if (isAbsolute) return segments.length ? `/${segments.join("/")}` : "/";
  return segments.join("/");
}

function isSecretPathFallback(input: string): boolean {
  if (!input || /[\x00-\x1f]/.test(input)) return true;
  const rawBase = basenameFallback(input);
  for (const re of SECRET_BASENAME_PATTERNS) {
    if (re.test(rawBase)) return true;
  }
  const cmp = comparisonFormFallback(input);
  const cmpBase = basenameFallback(cmp);
  for (const re of SECRET_BASENAME_PATTERNS) {
    if (re.test(cmpBase)) return true;
  }
  const withSlashes = cmp.startsWith("/") ? `${cmp}/` : `/${cmp}/`;
  for (const dir of PROTECTED_DIRS) {
    if (withSlashes.includes(`${dir}/`)) return true;
  }
  return false;
}

function isWriteBlockedFallback(input: string): boolean {
  if (isSecretPathFallback(input)) return true;
  const cmp = comparisonFormFallback(input);
  const cmpForPrefix = cmp.startsWith("/") ? cmp : `/${cmp}`;
  const withSlash = `${cmpForPrefix}/`;
  for (const prefix of WRITE_DENY_PREFIXES) {
    if (cmpForPrefix.startsWith(prefix) || withSlash.startsWith(prefix)) {
      return true;
    }
  }
  return false;
}

function fuzzyScorePathsFallback(
  query: string,
  paths: readonly string[],
  limit: number,
): FuzzyScoreHit[] {
  const trimmed = query.trim();
  if (!trimmed || limit <= 0 || paths.length === 0) return [];
  const terms = trimmed.split(/\s+/);
  const hits: FuzzyScoreHit[] = [];

  for (let index = 0; index < paths.length; index += 1) {
    const candidate = paths[index];
    let total = 0;
    let matched = true;
    for (const term of terms) {
      const score = scoreSingleTerm(term, candidate);
      if (score === null) {
        matched = false;
        break;
      }
      total += score;
    }
    if (matched) {
      if (
        terms.length === 1 &&
        candidate.toLowerCase() === trimmed.toLowerCase()
      ) {
        total += 64;
      }
      hits.push({ index, score: total });
    }
  }

  hits.sort((a, b) => {
    if (b.score !== a.score) return b.score - a.score;
    const lenDiff = paths[a.index].length - paths[b.index].length;
    if (lenDiff !== 0) return lenDiff;
    return paths[a.index].localeCompare(paths[b.index]);
  });

  return hits.slice(0, limit);
}

function scoreSingleTerm(term: string, candidate: string): number | null {
  const caseSensitive = term !== term.toLowerCase();
  const q = caseSensitive ? term : term.toLowerCase();
  const c = caseSensitive ? candidate : candidate.toLowerCase();
  const basenameStart =
    Math.max(candidate.lastIndexOf("/"), candidate.lastIndexOf("\\")) + 1;

  let qi = 0;
  let score = 0;
  let prevMatch = -1;

  for (let j = 0; j < c.length && qi < q.length; j += 1) {
    if (c[j] !== q[qi]) continue;
    score += 16;
    if (j === 0) score += 18;
    else if (candidate[j - 1] === "/" || candidate[j - 1] === "\\") score += 22;
    else if ("_-. ".includes(candidate[j - 1])) score += 16;
    if (j >= basenameStart) score += 12;
    if (term[qi] === candidate[j]) score += 4;
    if (prevMatch >= 0) {
      if (prevMatch + 1 === j) score += 14;
      else score -= 4 + (j - prevMatch - 1);
    }
    prevMatch = j;
    qi += 1;
  }

  return qi === q.length ? score : null;
}
