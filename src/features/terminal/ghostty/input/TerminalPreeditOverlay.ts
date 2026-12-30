import {
  fontCss,
  rgbToCss,
  type TerminalFontMetrics,
  type TerminalGpuTheme,
} from "@/features/terminal/ghostty/gpu/terminalVisuals";

export class TerminalPreeditOverlay {
  private el: HTMLDivElement | null = null;
  private text = "";

  constructor(private readonly root: HTMLElement) {}

  set(
    text: string | null,
    cursor: { readonly x: number; readonly y: number },
    metrics: TerminalFontMetrics,
    theme: TerminalGpuTheme,
    cols: number,
    rows: number,
    shiftY = 0,
  ): void {
    const next = text ?? "";
    if (!next) {
      this.clear();
      return;
    }
    const el = this.ensureElement();
    if (this.text !== next) {
      this.text = next;
      el.textContent = next;
    }
    el.style.display = "block";
    el.style.font = fontCss(metrics.font, false, false);
    el.style.height = `${metrics.cellHeight}px`;
    el.style.lineHeight = `${metrics.cellHeight}px`;
    el.style.color = rgbToCss(theme.foreground);
    el.style.backgroundColor = rgbToCss(theme.background);
    el.style.textDecorationColor = rgbToCss(theme.cursor);
    this.applyPosition(el, cursor, metrics, cols, rows, shiftY);
  }

  reposition(
    cursor: { readonly x: number; readonly y: number },
    metrics: TerminalFontMetrics,
    cols: number,
    rows: number,
    shiftY = 0,
  ): void {
    if (!this.text || !this.el) return;
    this.applyPosition(this.el, cursor, metrics, cols, rows, shiftY);
  }

  clear(): void {
    if (!this.text && !this.el) return;
    this.text = "";
    if (!this.el) return;
    this.el.textContent = "";
    this.el.style.display = "none";
  }

  dispose(): void {
    this.clear();
    this.el?.remove();
    this.el = null;
  }

  private ensureElement(): HTMLDivElement {
    if (this.el) return this.el;
    const el = document.createElement("div");
    el.setAttribute("data-terax-ime-preedit", "");
    el.setAttribute("aria-hidden", "true");
    el.style.cssText =
      "position:absolute;left:0;top:0;z-index:15;pointer-events:none;white-space:pre;box-sizing:border-box;text-decoration:underline;text-underline-offset:2px;border-radius:2px;display:none;";
    this.root.append(el);
    this.el = el;
    return el;
  }

  private applyPosition(
    el: HTMLDivElement,
    cursor: { readonly x: number; readonly y: number },
    metrics: Pick<TerminalFontMetrics, "cellWidth" | "cellHeight">,
    cols: number,
    rows: number,
    shiftY: number,
  ): void {
    const rawLeft = Math.max(0, Math.min(cols - 1, cursor.x)) * metrics.cellWidth;
    const rootWidth = this.root.clientWidth;
    const elWidth = el.offsetWidth;
    const leftPx =
      rootWidth > 0 && elWidth > 0
        ? Math.max(0, Math.min(rawLeft, rootWidth - elWidth))
        : rawLeft;
    const topPx = Math.max(
      0,
      Math.min(rows - 1, cursor.y) * metrics.cellHeight - shiftY,
    );
    const left = `${leftPx}px`;
    const top = `${topPx}px`;
    if (el.style.left !== left) el.style.left = left;
    if (el.style.top !== top) el.style.top = top;
  }
}
