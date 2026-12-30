import { MarkdownCode, markdownCodeText } from "@/components/ai-elements/markdown-code";
import { Button } from "@/components/ui/button";
import {
  CheckmarkCircle01Icon,
  CopyIcon,
} from "@hugeicons/core-free-icons";
import { HugeiconsIcon } from "@hugeicons/react";
import { type ReactNode, useEffect, useRef, useState } from "react";
import { MermaidDiagram } from "./MermaidDiagram";
import {
  extractCodeLanguage,
  isMermaidLanguage,
  isPlainTextCodeBlock,
} from "./mermaidRuntime";

function PlainDiagramCodeBlock({
  code,
  label,
}: {
  code: string;
  label: string;
}) {
  const [copied, setCopied] = useState(false);
  const timerRef = useRef<number>(0);

  useEffect(() => () => window.clearTimeout(timerRef.current), []);

  const onCopy = async () => {
    if (!navigator?.clipboard?.writeText) return;
    try {
      await navigator.clipboard.writeText(code);
      setCopied(true);
      window.clearTimeout(timerRef.current);
      timerRef.current = window.setTimeout(() => setCopied(false), 1500);
    } catch {
      /* ignore clipboard write errors */
    }
  };

  return (
    <div className="not-prose my-2 overflow-hidden rounded-lg border border-border/50 bg-muted/30">
      <div className="flex items-center justify-between gap-2 border-b border-border/40 bg-muted/20 px-3 py-1">
        <span className="font-mono text-[10px] uppercase tracking-wide text-muted-foreground">
          {label}
        </span>
        <Button
          type="button"
          size="icon"
          variant="ghost"
          onClick={onCopy}
          className="size-5 shrink-0 text-muted-foreground hover:text-foreground"
          aria-label="Copy code"
        >
          <HugeiconsIcon
            icon={copied ? CheckmarkCircle01Icon : CopyIcon}
            size={11}
            strokeWidth={1.75}
          />
        </Button>
      </div>
      <div className="overflow-x-auto">
        <pre className="m-0 whitespace-pre px-3 py-2.5 font-mono text-[11.5px] leading-snug text-foreground">
          {code}
        </pre>
      </div>
    </div>
  );
}

export function MarkdownCodeBlock({
  className,
  children,
  ...rest
}: {
  className?: string;
  children?: ReactNode;
}) {
  const rawCode = markdownCodeText(children).replace(/\n$/, "");

  if (isMermaidLanguage(className)) {
    return <MermaidDiagram code={rawCode} />;
  }

  if (isPlainTextCodeBlock(className, rawCode)) {
    const label = extractCodeLanguage(className) ?? "text";
    return <PlainDiagramCodeBlock code={rawCode} label={label} />;
  }

  return (
    <MarkdownCode className={className} {...rest}>
      {children}
    </MarkdownCode>
  );
}
