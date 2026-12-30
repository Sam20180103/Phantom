import { readFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";

const here = path.dirname(fileURLToPath(import.meta.url));
const paneSrc = readFileSync(path.join(here, "MarkdownPreviewPane.tsx"), "utf8");
const runtimeSrc = readFileSync(path.join(here, "mermaidRuntime.ts"), "utf8");
const diagramSrc = readFileSync(path.join(here, "MermaidDiagram.tsx"), "utf8");
const codeBlockSrc = readFileSync(
  path.join(here, "MarkdownCodeBlock.tsx"),
  "utf8",
);
const streamdownMatch = paneSrc.match(/<Streamdown[\s\S]*?<\/Streamdown>/);
const streamdownJsx = streamdownMatch?.[0] ?? "";

describe("MarkdownPreviewPane Streamdown configuration", () => {
  it("renders complete markdown files in static mode", () => {
    expect(streamdownJsx).toMatch(/mode="static"/);
  });

  it("does not run streaming incomplete-markdown repair for files", () => {
    expect(streamdownJsx).toMatch(/parseIncompleteMarkdown=\{false\}/);
  });

  it("wires MarkdownCodeBlock into Streamdown components.code", () => {
    expect(paneSrc).toMatch(/const components = \{\s*code:\s*MarkdownCodeBlock\s*\}/);
    expect(streamdownJsx).toMatch(/components=\{components\}/);
  });

  it("loads mermaid strictly via dynamic import", () => {
    expect(runtimeSrc).toMatch(/import\(["']mermaid["']\)/);
    expect(runtimeSrc).not.toMatch(
      /(?:^|\n)\s*import\s+(?!type[\s{])[^"']*from\s*["']mermaid["']/,
    );
  });

  it("contains no em-dashes across markdown preview modules", () => {
    for (const src of [paneSrc, runtimeSrc, diagramSrc, codeBlockSrc]) {
      expect(src).not.toContain("\u2014");
    }
  });
});
