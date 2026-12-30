import { beforeEach, describe, expect, it, vi } from "vitest";
import {
  buildMermaidConfig,
  extractCodeLanguage,
  formatMermaidError,
  isMermaidLanguage,
  isPlainTextCodeBlock,
  nextMermaidRenderId,
  renderMermaidDiagram,
  sanitizeMermaidSvg,
} from "./mermaidRuntime";

const mockInitialize = vi.fn();
const mockRender = vi.fn();

vi.mock("mermaid", () => ({
  default: {
    initialize: (...args: unknown[]) => mockInitialize(...args),
    render: (...args: unknown[]) => mockRender(...args),
  },
}));

describe("markdown code language classification", () => {
  it("extracts language names case-insensitively", () => {
    expect(extractCodeLanguage("language-mermaid")).toBe("mermaid");
    expect(extractCodeLanguage("language-MERMAID")).toBe("mermaid");
    expect(extractCodeLanguage("hljs language-typescript")).toBe("typescript");
    expect(extractCodeLanguage("inline-code")).toBeNull();
    expect(extractCodeLanguage(undefined)).toBeNull();
  });

  it("detects mermaid fenced blocks", () => {
    expect(isMermaidLanguage("language-mermaid")).toBe(true);
    expect(isMermaidLanguage("prose language-Mermaid")).toBe(true);
    expect(isMermaidLanguage("language-ts")).toBe(false);
    expect(isMermaidLanguage(undefined)).toBe(false);
  });

  it("detects plain text and multiline unfenced ASCII blocks", () => {
    expect(isPlainTextCodeBlock("language-text", "A -> B")).toBe(true);
    expect(isPlainTextCodeBlock("language-plaintext", "A -> B")).toBe(true);
    expect(isPlainTextCodeBlock("language-txt", "A -> B")).toBe(true);
    expect(isPlainTextCodeBlock("language-ascii", "+---+")).toBe(true);
    expect(isPlainTextCodeBlock(undefined, "+---+\n| A |\n+---+")).toBe(true);
    expect(isPlainTextCodeBlock(undefined, "inlineSymbol")).toBe(false);
    expect(isPlainTextCodeBlock("language-rust", "fn main() {}\n")).toBe(false);
    expect(isPlainTextCodeBlock("language-mermaid", "graph TD\nA-->B")).toBe(
      false,
    );
  });
});

describe("mermaid config and SVG guard", () => {
  it("builds strict non-autoloading configs matching theme mode", () => {
    const darkCfg = buildMermaidConfig("dark");
    expect(darkCfg.startOnLoad).toBe(false);
    expect(darkCfg.securityLevel).toBe("strict");
    expect(darkCfg.theme).toBe("dark");

    const lightCfg = buildMermaidConfig("light");
    expect(lightCfg.startOnLoad).toBe(false);
    expect(lightCfg.securityLevel).toBe("strict");
    expect(lightCfg.theme).toBe("default");
  });

  it("generates strictly unique monotonic render IDs", () => {
    const a = nextMermaidRenderId();
    const b = nextMermaidRenderId();
    expect(a).not.toBe(b);
    expect(a).toMatch(/^phantom-mermaid-\d+$/);
    expect(b).toMatch(/^phantom-mermaid-\d+$/);
  });

  it("sanitizes dangerous SVG constructs and rejects non-SVG output", () => {
    const dirty =
      '<svg viewBox="0 0 10 10" onload="alert(1)"><script>evil()</script><a href="javascript:alert(2)" xlink:href="javascript:void(0)"><rect onclick="bad()" /></a></svg>';
    const clean = sanitizeMermaidSvg(dirty);
    expect(clean).toContain("<svg");
    expect(clean).not.toContain("<script");
    expect(clean).not.toContain("onload=");
    expect(clean).not.toContain("onclick=");
    expect(clean).not.toMatch(/javascript:/i);

    expect(() => sanitizeMermaidSvg("<div>not svg</div>")).toThrow(
      /valid SVG/i,
    );
  });

  it("formats unknown and Error failure reasons cleanly", () => {
    expect(formatMermaidError(new Error("Parse error on line 2"))).toBe(
      "Parse error on line 2",
    );
    expect(formatMermaidError("Syntax error")).toBe("Syntax error");
    expect(formatMermaidError("   ")).toBe("Unknown diagram rendering error.");
    expect(formatMermaidError(null)).toBe("Unknown diagram rendering error.");
  });
});

describe("renderMermaidDiagram runtime", () => {
  beforeEach(() => {
    mockInitialize.mockReset();
    mockRender.mockReset();
  });

  it("initializes with strict security, re-initializes on theme switch, and renders SVG", async () => {
    mockRender.mockResolvedValue({
      svg: '<svg viewBox="0 0 100 50"><g /></svg>',
    });

    const darkSvg = await renderMermaidDiagram("flowchart TD\nA --> B", "dark");
    expect(darkSvg).toContain("<svg");
    expect(mockInitialize).toHaveBeenCalledWith(
      expect.objectContaining({
        startOnLoad: false,
        securityLevel: "strict",
        theme: "dark",
      }),
    );

    const lightSvg = await renderMermaidDiagram(
      "flowchart TD\nA --> B",
      "light",
    );
    expect(lightSvg).toContain("<svg");
    expect(mockInitialize).toHaveBeenLastCalledWith(
      expect.objectContaining({
        startOnLoad: false,
        securityLevel: "strict",
        theme: "default",
      }),
    );
  });

  it("skips rendering when cancelled before execution", async () => {
    const result = await renderMermaidDiagram(
      "flowchart TD\nA --> B",
      "light",
      () => true,
    );
    expect(result).toBeNull();
    expect(mockRender).not.toHaveBeenCalled();
  });

  it("rejects empty source and recovers the queue after a syntax error", async () => {
    await expect(renderMermaidDiagram("   \n  ", "light")).rejects.toThrow(
      /Empty Mermaid diagram source/i,
    );

    mockRender.mockRejectedValueOnce(new Error("Lexical error on line 1"));
    await expect(
      renderMermaidDiagram("not valid mermaid", "light"),
    ).rejects.toThrow("Lexical error on line 1");

    mockRender.mockResolvedValueOnce({
      svg: '<svg viewBox="0 0 10 10"><rect /></svg>',
    });
    const recovered = await renderMermaidDiagram("graph LR\nA --> B", "light");
    expect(recovered).toContain("<rect />");
  });
});
