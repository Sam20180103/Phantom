import { Button } from "@/components/ui/button";
import { cn } from "@/lib/utils";
import {
  CheckmarkCircle01Icon,
  CopyIcon,
} from "@hugeicons/core-free-icons";
import { HugeiconsIcon } from "@hugeicons/react";
import { useEffect, useRef, useState } from "react";
import {
  formatMermaidError,
  type MermaidThemeMode,
  readDocumentThemeMode,
  renderMermaidDiagram,
} from "./mermaidRuntime";

export type MermaidViewMode = "diagram" | "source";

type RenderState =
  | { kind: "loading" }
  | { kind: "ready"; svg: string }
  | { kind: "error"; message: string };

function useDocumentThemeMode(): MermaidThemeMode {
  const [mode, setMode] = useState<MermaidThemeMode>(readDocumentThemeMode);

  useEffect(() => {
    if (typeof document === "undefined" || typeof MutationObserver === "undefined") {
      return;
    }
    const root = document.documentElement;
    const sync = () => {
      const next = readDocumentThemeMode();
      setMode((prev) => (prev === next ? prev : next));
    };
    sync();
    const observer = new MutationObserver(sync);
    observer.observe(root, { attributes: true, attributeFilter: ["class"] });
    return () => observer.disconnect();
  }, []);

  return mode;
}

type Props = {
  code: string;
};

export function MermaidDiagram({ code }: Props) {
  const themeMode = useDocumentThemeMode();
  const [viewMode, setViewMode] = useState<MermaidViewMode>("diagram");
  const [state, setState] = useState<RenderState>({ kind: "loading" });
  const [copied, setCopied] = useState(false);
  const copyTimerRef = useRef<number>(0);

  useEffect(() => () => window.clearTimeout(copyTimerRef.current), []);

  useEffect(() => {
    let cancelled = false;
    setState({ kind: "loading" });

    renderMermaidDiagram(code, themeMode, () => cancelled)
      .then((svg) => {
        if (cancelled || svg === null) return;
        setState({ kind: "ready", svg });
      })
      .catch((error) => {
        if (cancelled) return;
        setState({ kind: "error", message: formatMermaidError(error) });
      });

    return () => {
      cancelled = true;
    };
  }, [code, themeMode]);

  const onCopy = async () => {
    if (!navigator?.clipboard?.writeText) return;
    try {
      await navigator.clipboard.writeText(code);
      setCopied(true);
      window.clearTimeout(copyTimerRef.current);
      copyTimerRef.current = window.setTimeout(() => setCopied(false), 1500);
    } catch {
      /* ignore clipboard write errors */
    }
  };

  return (
    <div className="not-prose my-3 overflow-hidden rounded-lg border border-border/60 bg-muted/25">
      <div className="flex items-center justify-between gap-2 border-b border-border/40 bg-muted/25 px-3 py-1.5">
        <div className="flex items-center gap-2">
          <span className="font-mono text-[10px] uppercase tracking-wide text-muted-foreground">
            mermaid
          </span>
          {state.kind === "error" && (
            <span className="rounded bg-destructive/15 px-1.5 py-0.5 text-[10px] font-medium text-destructive">
              Render error
            </span>
          )}
        </div>
        <div className="flex items-center gap-1.5">
          <div className="inline-flex items-center gap-0.5 rounded-md border border-border/50 bg-background/60 p-0.5 text-[10px]">
            <button
              type="button"
              onClick={() => setViewMode("diagram")}
              className={cn(
                "rounded px-1.5 py-0.5 transition-colors",
                viewMode === "diagram"
                  ? "bg-accent text-foreground"
                  : "text-muted-foreground hover:text-foreground",
              )}
            >
              Diagram
            </button>
            <button
              type="button"
              onClick={() => setViewMode("source")}
              className={cn(
                "rounded px-1.5 py-0.5 transition-colors",
                viewMode === "source"
                  ? "bg-accent text-foreground"
                  : "text-muted-foreground hover:text-foreground",
              )}
            >
              Source
            </button>
          </div>
          <Button
            type="button"
            size="icon"
            variant="ghost"
            onClick={onCopy}
            className="size-5 shrink-0 text-muted-foreground hover:text-foreground"
            aria-label="Copy Mermaid source"
            title="Copy Mermaid source"
          >
            <HugeiconsIcon
              icon={copied ? CheckmarkCircle01Icon : CopyIcon}
              size={11}
              strokeWidth={1.75}
            />
          </Button>
        </div>
      </div>

      {viewMode === "source" ? (
        <div className="overflow-x-auto bg-background/40">
          <pre className="m-0 whitespace-pre px-3 py-2.5 font-mono text-[11.5px] leading-relaxed text-foreground">
            {code}
          </pre>
        </div>
      ) : state.kind === "loading" ? (
        <div className="flex items-center gap-2 bg-background/30 px-4 py-6 text-[12px] text-muted-foreground">
          <span className="inline-block size-1.5 animate-pulse rounded-full bg-muted-foreground/60" />
          <span>Rendering diagram...</span>
        </div>
      ) : state.kind === "error" ? (
        <div className="bg-background/40">
          <div className="border-b border-destructive/20 bg-destructive/10 px-3 py-2 text-[11.5px] text-destructive">
            Failed to render Mermaid diagram: {state.message}
          </div>
          <div className="overflow-x-auto">
            <pre className="m-0 whitespace-pre px-3 py-2.5 font-mono text-[11.5px] leading-relaxed text-foreground">
              {code}
            </pre>
          </div>
        </div>
      ) : (
        <div className="overflow-x-auto bg-background/30 p-4">
          <div
            className="flex min-w-fit justify-center [&_svg]:h-auto [&_svg]:max-w-full"
            // biome-ignore lint/security/noDangerouslySetInnerHtml: SVG is generated under Mermaid securityLevel="strict" and passed through sanitizeMermaidSvg.
            dangerouslySetInnerHTML={{ __html: state.svg }}
          />
        </div>
      )}
    </div>
  );
}
