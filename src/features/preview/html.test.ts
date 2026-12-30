import { isHtmlPath } from "@/lib/utils";
import { readFileSync } from "node:fs";
import { expect, it } from "vitest";
import { relativeFile } from "./html";

it("recognizes HTML files and resolves references inside the project", () => {
  const resolve = (ref: string) =>
    relativeFile("/work", "/work/docs/a #1.HTML", ref);
  expect(isHtmlPath("a.HTML")).toBe(true);
  expect(isHtmlPath("a.htm")).toBe(true);
  expect(isHtmlPath("a.html.txt")).toBe(false);
  expect(resolve("../assets/a%20b.css?v=3")).toBe("/work/assets/a b.css");
  expect(resolve("步骤.htm#next")).toBe("/work/docs/步骤.htm");
  for (const ref of [
    "../../work2/x.js",
    "../%2e%2e/x.js",
    "/x.js",
    "https://example.org/",
    "#id",
    "file:///x",
    "%zz",
  ]) {
    expect(resolve(ref)).toBeUndefined();
  }
});

it("runs prototype scripts without sharing the host origin", () => {
  const source = readFileSync(
    new URL("./HtmlPreview.tsx", import.meta.url),
    "utf8",
  );
  expect(source).toMatch(/<iframe\s[^>]*sandbox="allow-scripts"/);
  expect(source).toContain("event.source !== frame.current.contentWindow");
});
