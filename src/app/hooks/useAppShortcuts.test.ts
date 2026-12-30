import type { Tab } from "@/shell/tabs";
import { describe, expect, it } from "vitest";
import { isShortcutDisabledForContext } from "./useAppShortcuts";

const singleTerminalTab = {
  kind: "terminal",
  id: 1,
  blocks: false,
  paneTree: { kind: "leaf", id: 10 },
} as unknown as Tab;

const splitBlockTerminalTab = {
  kind: "terminal",
  id: 2,
  blocks: true,
  paneTree: {
    kind: "split",
    dir: "row",
    sizes: [50, 50],
    children: [
      { kind: "leaf", id: 10 },
      { kind: "leaf", id: 11 },
    ],
  },
} as unknown as Tab;

const editorTab = { kind: "editor", id: 3, path: "/a.ts" } as unknown as Tab;

describe("isShortcutDisabledForContext", () => {
  it("defers plain Ctrl+B in terminal but allows Shift+Ctrl+B", () => {
    expect(
      isShortcutDisabledForContext("sidebar.toggle", {
        activeTab: singleTerminalTab,
        inTerminal: true,
        shiftKey: false,
        captureActiveSelection: () => null,
      }),
    ).toBe(true);
    expect(
      isShortcutDisabledForContext("sidebar.toggle", {
        activeTab: singleTerminalTab,
        inTerminal: true,
        shiftKey: true,
        captureActiveSelection: () => null,
      }),
    ).toBe(false);
    expect(
      isShortcutDisabledForContext("sidebar.toggle", {
        activeTab: editorTab,
        inTerminal: false,
        shiftKey: false,
        captureActiveSelection: () => null,
      }),
    ).toBe(false);
  });

  it("gates terminal.clear and block shortcuts by terminal focus and block mode", () => {
    expect(
      isShortcutDisabledForContext("terminal.clear", {
        activeTab: singleTerminalTab,
        inTerminal: false,
        shiftKey: false,
        captureActiveSelection: () => null,
      }),
    ).toBe(true);
    expect(
      isShortcutDisabledForContext("terminal.clear", {
        activeTab: singleTerminalTab,
        inTerminal: true,
        shiftKey: false,
        captureActiveSelection: () => null,
      }),
    ).toBe(false);
    expect(
      isShortcutDisabledForContext("blocks.prev", {
        activeTab: singleTerminalTab,
        inTerminal: true,
        shiftKey: false,
        captureActiveSelection: () => null,
      }),
    ).toBe(true);
    expect(
      isShortcutDisabledForContext("blocks.prev", {
        activeTab: splitBlockTerminalTab,
        inTerminal: true,
        shiftKey: false,
        captureActiveSelection: () => null,
      }),
    ).toBe(false);
  });

  it("gates editor-only shortcuts and ai.askSelection in terminal", () => {
    expect(
      isShortcutDisabledForContext("editor.undo", {
        activeTab: singleTerminalTab,
        inTerminal: true,
        shiftKey: false,
        captureActiveSelection: () => null,
      }),
    ).toBe(true);
    expect(
      isShortcutDisabledForContext("editor.undo", {
        activeTab: editorTab,
        inTerminal: false,
        shiftKey: false,
        captureActiveSelection: () => null,
      }),
    ).toBe(false);
    expect(
      isShortcutDisabledForContext("ai.askSelection", {
        activeTab: singleTerminalTab,
        inTerminal: true,
        shiftKey: false,
        captureActiveSelection: () => "   ",
      }),
    ).toBe(true);
    expect(
      isShortcutDisabledForContext("ai.askSelection", {
        activeTab: singleTerminalTab,
        inTerminal: true,
        shiftKey: false,
        captureActiveSelection: () => "selected text",
      }),
    ).toBe(false);
  });
});
