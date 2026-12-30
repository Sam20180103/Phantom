import { afterEach, describe, expect, it } from "vitest";
import type {
  TerminalFontMetrics,
  TerminalGpuTheme,
} from "@/features/terminal/ghostty/gpu/terminalVisuals";
import { TerminalPreeditOverlay } from "@/features/terminal/ghostty/input/TerminalPreeditOverlay";

const metrics: TerminalFontMetrics = {
  font: {
    family: "monospace",
    size: 14,
    lineHeight: 1.2,
    letterSpacing: 0,
    weight: "400",
  },
  scale: 1,
  deviceCellWidth: 8,
  deviceCellHeight: 18,
  deviceBaseline: 14,
  cellWidth: 8,
  cellHeight: 18,
  baseline: 14,
};

const theme: TerminalGpuTheme = {
  background: [16, 18, 22],
  foreground: [230, 234, 240],
  cursor: [255, 160, 40],
  selection: { color: [60, 100, 180], alpha: 0.4 },
  palette: [],
};

const originalDocument = globalThis.document;

function fakeDom(rootWidth: number, elWidth: number) {
  const appended: FakeDiv[] = [];
  class FakeDiv {
    attributes = new Map<string, string>();
    style: Record<string, string> = { cssText: "" };
    textContent = "";
    removed = false;
    clientWidth = rootWidth;
    offsetWidth = elWidth;
    setAttribute(k: string, v: string) {
      this.attributes.set(k, v);
    }
    append(child: FakeDiv) {
      appended.push(child);
    }
    remove() {
      this.removed = true;
    }
  }
  const root = new FakeDiv();
  (globalThis as { document?: unknown }).document = {
    createElement: () => new FakeDiv(),
  };
  return { root, appended };
}

afterEach(() => {
  (globalThis as { document?: unknown }).document = originalDocument;
});

describe("TerminalPreeditOverlay", () => {
  it("lazily renders underlined preedit text clamped inside the terminal root", () => {
    const { root, appended } = fakeDom(200, 48);
    const overlay = new TerminalPreeditOverlay(root as unknown as HTMLElement);

    overlay.reposition({ x: 5, y: 2 }, metrics, 80, 24);
    expect(appended).toHaveLength(0);

    overlay.set("shu'f", { x: 24, y: 10 }, metrics, theme, 80, 24, 20);
    expect(appended).toHaveLength(1);
    const el = appended[0];
    expect(el.attributes.get("data-terax-ime-preedit")).toBe("");
    expect(el.attributes.get("aria-hidden")).toBe("true");
    expect(el.textContent).toBe("shu'f");
    expect(el.style.display).toBe("block");
    expect(el.style.color).toBe("rgb(230 234 240)");
    expect(el.style.backgroundColor).toBe("rgb(16 18 22)");
    expect(el.style.textDecorationColor).toBe("rgb(255 160 40)");
    expect(el.style.left).toBe("152px");
    expect(el.style.top).toBe("160px");

    overlay.reposition({ x: 3, y: 4 }, metrics, 80, 24, 0);
    expect(el.style.left).toBe("24px");
    expect(el.style.top).toBe("72px");

    overlay.set(null, { x: 3, y: 4 }, metrics, theme, 80, 24, 0);
    expect(el.textContent).toBe("");
    expect(el.style.display).toBe("none");

    overlay.dispose();
    expect(el.removed).toBe(true);
  });
});
