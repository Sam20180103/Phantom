import type { Tab } from "@/shell/tabs";
import { describe, expect, it } from "vitest";
import {
  computeRenamedEditorUpdates,
  resolveActiveFilePath,
} from "./useAppFileActions";

describe("resolveActiveFilePath", () => {
  it("returns editor path directly", () => {
    const tab = { kind: "editor", id: 1, path: "/repo/src/a.ts" } as Tab;
    expect(resolveActiveFilePath(tab)).toBe("/repo/src/a.ts");
  });

  it("joins repoRoot and relative path for git-diff and git-commit-file tabs", () => {
    const diffTab = {
      kind: "git-diff",
      id: 2,
      repoRoot: "/repo/",
      path: "src/b.ts",
    } as Tab;
    const commitTab = {
      kind: "git-commit-file",
      id: 3,
      repoRoot: "/repo",
      path: "src/c.ts",
    } as Tab;
    expect(resolveActiveFilePath(diffTab)).toBe("/repo/src/b.ts");
    expect(resolveActiveFilePath(commitTab)).toBe("/repo/src/c.ts");
  });

  it("preserves absolute git-diff paths", () => {
    const absWin = {
      kind: "git-diff",
      id: 4,
      repoRoot: "C:\\repo",
      path: "C:\\repo\\file.ts",
    } as Tab;
    expect(resolveActiveFilePath(absWin)).toBe("C:\\repo\\file.ts");
  });

  it("returns null for non-file tabs", () => {
    const termTab = { kind: "terminal", id: 5 } as Tab;
    expect(resolveActiveFilePath(termTab)).toBeNull();
    expect(resolveActiveFilePath(undefined)).toBeNull();
  });
});

describe("computeRenamedEditorUpdates", () => {
  it("renames exact file matches and descendant paths inside renamed folders", () => {
    const tabs = [
      { kind: "editor", id: 1, path: "/repo/old.ts", title: "old.ts" },
      { kind: "editor", id: 2, path: "/repo/dir/a.ts", title: "a.ts" },
      { kind: "editor", id: 3, path: "/repo/dir-extra/b.ts", title: "b.ts" },
      { kind: "terminal", id: 4 },
    ] as Tab[];

    expect(
      computeRenamedEditorUpdates(tabs, "/repo/old.ts", "/repo/new.ts"),
    ).toEqual([{ id: 1, path: "/repo/new.ts", title: "new.ts" }]);

    expect(
      computeRenamedEditorUpdates(tabs, "/repo/dir", "/repo/renamed"),
    ).toEqual([{ id: 2, path: "/repo/renamed/a.ts", title: "a.ts" }]);
  });
});
