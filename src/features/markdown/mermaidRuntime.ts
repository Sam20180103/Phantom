import type { InitializeConfig, Mermaid } from "mermaid";

export type MermaidThemeMode = "dark" | "light";

const MERMAID_LANG_RE = /\blanguage-([^\s]+)/i;
const PLAIN_TEXT_LANGS = new Set(["text", "plaintext", "txt", "ascii"]);

let mermaidPromise: Promise<Mermaid> | null = null;
let renderQueue: Promise<void> = Promise.resolve();
let renderSeq = 0;
let initializedTheme: MermaidThemeMode | null = null;

export function extractCodeLanguage(className?: string): string | null {
  if (!className) return null;
  const match = className.match(MERMAID_LANG_RE);
  return match?.[1] ? match[1].toLowerCase() : null;
}

export function isMermaidLanguage(className?: string): boolean {
  return extractCodeLanguage(className) === "mermaid";
}

export function isPlainTextCodeBlock(
  className: string | undefined,
  code: string,
): boolean {
  const lang = extractCodeLanguage(className);
  if (lang !== null) {
    return PLAIN_TEXT_LANGS.has(lang);
  }
  return code.includes("\n");
}

export function nextMermaidRenderId(): string {
  renderSeq += 1;
  return `phantom-mermaid-${renderSeq}`;
}

export function readDocumentThemeMode(): MermaidThemeMode {
  if (typeof document === "undefined") return "dark";
  return document.documentElement.classList.contains("dark") ? "dark" : "light";
}

export function buildMermaidConfig(mode: MermaidThemeMode): InitializeConfig {
  return {
    startOnLoad: false,
    securityLevel: "strict",
    theme: mode === "dark" ? "dark" : "default",
    fontFamily: "var(--font-sans, ui-sans-serif, system-ui, sans-serif)",
  };
}

export function sanitizeMermaidSvg(rawSvg: string): string {
  const trimmed = rawSvg.trim();
  if (!/<svg[\s>]/i.test(trimmed) || !/<\/svg>\s*$/i.test(trimmed)) {
    throw new Error("Mermaid did not produce a valid SVG document.");
  }

  return trimmed
    .replace(/<script\b[^>]*>[\s\S]*?<\/script>/gi, "")
    .replace(/\son[a-z]+\s*=\s*(?:"[^"]*"|'[^']*'|[^\s>]+)/gi, "")
    .replace(
      /((?:xlink:)?href\s*=\s*["'])\s*javascript:[^"']*(["'])/gi,
      "$1#$2",
    );
}

export function formatMermaidError(error: unknown): string {
  if (error instanceof Error && error.message.trim().length > 0) {
    return error.message.trim();
  }
  if (typeof error === "string" && error.trim().length > 0) {
    return error.trim();
  }
  return "Unknown diagram rendering error.";
}

async function loadMermaid(): Promise<Mermaid> {
  if (!mermaidPromise) {
    mermaidPromise = import("mermaid").then((mod) => mod.default);
  }
  try {
    return await mermaidPromise;
  } catch (error) {
    mermaidPromise = null;
    throw error;
  }
}

export async function renderMermaidDiagram(
  source: string,
  mode: MermaidThemeMode,
  isCancelled?: () => boolean,
): Promise<string | null> {
  const trimmed = source.trim();
  if (!trimmed) {
    throw new Error("Empty Mermaid diagram source.");
  }

  let release: () => void = () => {};
  const previous = renderQueue;
  renderQueue = new Promise<void>((resolve) => {
    release = resolve;
  });

  await previous;

  try {
    if (isCancelled?.()) return null;

    const mermaid = await loadMermaid();
    if (isCancelled?.()) return null;

    if (initializedTheme !== mode) {
      mermaid.initialize(buildMermaidConfig(mode));
      initializedTheme = mode;
    }

    const renderId = nextMermaidRenderId();
    try {
      const result = await mermaid.render(renderId, trimmed);
      if (isCancelled?.()) return null;

      return sanitizeMermaidSvg(result.svg);
    } finally {
      if (typeof document !== "undefined") {
        document.getElementById(`d${renderId}`)?.remove();
      }
    }
  } finally {
    release();
  }
}
