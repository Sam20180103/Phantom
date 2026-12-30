import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { MarkdownCodeBlock } from "./MarkdownCodeBlock";
import { MermaidDiagram } from "./MermaidDiagram";

describe("MarkdownCodeBlock routing", () => {
  it("renders a Mermaid diagram card with Diagram/Source toggle and Copy button for language-mermaid", () => {
    const html = renderToStaticMarkup(
      <MarkdownCodeBlock className="language-mermaid">
        {"flowchart TB\nA --> B\n"}
      </MarkdownCodeBlock>,
    );
    expect(html).toContain("mermaid");
    expect(html).toContain("Diagram");
    expect(html).toContain("Source");
    expect(html).toContain("Copy Mermaid source");
    expect(html).toContain("Rendering diagram...");
  });

  it("renders plain text and unfenced multiline ASCII diagrams with whitespace-pre and horizontal scroll", () => {
    const textHtml = renderToStaticMarkup(
      <MarkdownCodeBlock className="language-text">
        {"+---+   +---+\n| A |-->| B |\n+---+   +---+\n"}
      </MarkdownCodeBlock>,
    );
    expect(textHtml).toContain("overflow-x-auto");
    expect(textHtml).toContain("whitespace-pre");
    expect(textHtml).toContain("| A |--&gt;| B |");

    const unfencedHtml = renderToStaticMarkup(
      <MarkdownCodeBlock>{"line1\nline2\n"}</MarkdownCodeBlock>,
    );
    expect(unfencedHtml).toContain("overflow-x-auto");
    expect(unfencedHtml).toContain("whitespace-pre");
    expect(unfencedHtml).toContain("text");
  });

  it("delegates inline code and regular fenced languages to MarkdownCode", () => {
    const inlineHtml = renderToStaticMarkup(
      <MarkdownCodeBlock>constValue</MarkdownCodeBlock>,
    );
    expect(inlineHtml).toContain("<code");
    expect(inlineHtml).toContain("constValue");

    const tsHtml = renderToStaticMarkup(
      <MarkdownCodeBlock className="language-ts">
        {"const x = 1;\n"}
      </MarkdownCodeBlock>,
    );
    expect(tsHtml).toContain("ts");
    expect(tsHtml).toContain("const x = 1;");
    expect(tsHtml).not.toContain("Rendering diagram...");
  });
});

describe("MermaidDiagram initial state", () => {
  it("renders loading placeholder before async Mermaid resolution", () => {
    const html = renderToStaticMarkup(
      <MermaidDiagram code={"graph TD\nA --> B"} />,
    );
    expect(html).toContain("Rendering diagram...");
    expect(html).toContain("Diagram");
    expect(html).toContain("Source");
  });
});
