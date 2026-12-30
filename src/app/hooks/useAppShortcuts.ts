import { TOGGLE_BLOCK_INPUT_EVENT } from "@/app/components/WorkspaceInputBar";
import { nextAttentionTarget } from "@/features/agents";
import type { EditorPaneHandle } from "@/features/editor";
import type { FileExplorerHandle } from "@/features/explorer";
import { openSettingsWindow } from "@/features/settings/openSettingsWindow";
import {
  clearFocusedTerminal,
  isTerminalSurfaceTarget,
  leafIds,
  navigateFocusedBlocks,
} from "@/features/terminal";
import { createCommandItems } from "@/shell/command-palette";
import type { SearchInlineHandle, SearchTarget } from "@/shell/header";
import {
  type ShortcutHandlers,
  type ShortcutId,
  shouldDisablePaneSwapShortcut,
  useGlobalShortcuts,
} from "@/shell/shortcuts";
import { useSpaces } from "@/shell/spaces";
import type { Tab } from "@/shell/tabs";
import { DEFAULT_SPACE_ID } from "@/shell/tabs/lib/useTabs";
import { type RefObject, useCallback, useMemo, useState } from "react";

export function isShortcutDisabledForContext(
  id: ShortcutId,
  ctx: {
    activeTab: Tab | undefined;
    inTerminal: boolean;
    shiftKey: boolean;
    captureActiveSelection: () => string | null;
  },
): boolean {
  const { activeTab, inTerminal, shiftKey, captureActiveSelection } = ctx;
  const terminalPaneCount =
    activeTab?.kind === "terminal" ? leafIds(activeTab.paneTree).length : null;
  if (shouldDisablePaneSwapShortcut(id, terminalPaneCount)) return true;
  if (
    id === "editor.undo" ||
    id === "editor.redo" ||
    id === "editor.aiComplete" ||
    id === "editor.codeComplete"
  ) {
    return activeTab?.kind !== "editor";
  }
  if (id === "ai.askSelection") {
    if (!inTerminal) return false;
    const sel = captureActiveSelection();
    return !sel?.trim();
  }
  if (id === "terminal.clear") {
    return !inTerminal;
  }
  if (
    id === "terminal.toggleInput" ||
    id === "blocks.prev" ||
    id === "blocks.next"
  ) {
    return !(activeTab?.kind === "terminal" && activeTab.blocks === true);
  }
  if (id === "sidebar.toggle") {
    // Ctrl+B is also Claude Code's background key; only Shift+Ctrl/Cmd+B toggles while terminal is focused.
    return inTerminal && !shiftKey;
  }
  return false;
}

type Params = {
  tabs: Tab[];
  tabsRef: RefObject<Tab[]>;
  activeId: number;
  activeTab: Tab | undefined;
  activeSpaceId: string | null;
  explorerRoot: string | null;
  home: string | null;
  searchTarget: SearchTarget;
  editorRefs: RefObject<Map<number, EditorPaneHandle>>;
  searchInlineRef: RefObject<SearchInlineHandle | null>;
  explorerRef: RefObject<FileExplorerHandle | null>;
  openNewTab: () => void;
  openNewBlockTab: () => void;
  openNewPrivateTab: () => void;
  openPreviewTab: (url: string) => number;
  setNewEditorOpen: (open: boolean) => void;
  setSwitcherOpen: (open: boolean) => void;
  setZenMode: React.Dispatch<React.SetStateAction<boolean>>;
  handleClose: (id: number) => Promise<void> | void;
  closeActivePane: (tabId: number) => void;
  stepSwitcher: (delta: 1 | -1) => void;
  selectByIndex: (index: number, spaceId: string) => void;
  cycleSpace: (delta: 1 | -1) => void;
  splitActivePane: (tabId: number, dir: "row" | "col") => void;
  focusNextPaneInTab: (tabId: number, delta: 1 | -1) => void;
  swapActivePane: (direction: "left" | "right" | "up" | "down") => void;
  toggleSourceControl: () => void;
  openGitGraphFromContext: () => void;
  hasComposer: boolean;
  togglePanelAndFocus: () => void;
  toggleMini: () => void;
  askFromSelection: () => void;
  captureActiveSelection: () => string | null;
  activateAgentTarget: (tabId: number, leafId: number) => void;
  toggleSidebar: () => void;
  toggleExplorerFocus: () => void;
  zoomIn: () => void;
  zoomOut: () => void;
  zoomReset: () => void;
  handleNewSpace: () => string;
};

export function useAppShortcuts({
  tabs,
  tabsRef,
  activeId,
  activeTab,
  activeSpaceId,
  explorerRoot,
  home,
  searchTarget,
  editorRefs,
  searchInlineRef,
  explorerRef,
  openNewTab,
  openNewBlockTab,
  openNewPrivateTab,
  openPreviewTab,
  setNewEditorOpen,
  setSwitcherOpen,
  setZenMode,
  handleClose,
  closeActivePane,
  stepSwitcher,
  selectByIndex,
  cycleSpace,
  splitActivePane,
  focusNextPaneInTab,
  swapActivePane,
  toggleSourceControl,
  openGitGraphFromContext,
  hasComposer,
  togglePanelAndFocus,
  toggleMini,
  askFromSelection,
  captureActiveSelection,
  activateAgentTarget,
  toggleSidebar,
  toggleExplorerFocus,
  zoomIn,
  zoomOut,
  zoomReset,
  handleNewSpace,
}: Params) {
  const [commandPaletteOpen, setCommandPaletteOpen] = useState(false);
  const [paletteInitialMode, setPaletteInitialMode] = useState<
    "commands" | "content"
  >("commands");

  const openCommandPalette = useCallback(
    (mode: "commands" | "content" = "commands") => {
      setPaletteInitialMode(mode);
      setCommandPaletteOpen(true);
    },
    [],
  );

  const splitActivePaneInActiveTab = useCallback(
    (dir: "row" | "col") => {
      const t = tabsRef.current.find((x) => x.id === activeId);
      if (t?.kind !== "terminal") return;
      splitActivePane(activeId, dir);
    },
    [activeId, splitActivePane, tabsRef],
  );

  const handleCloseTabOrPane = useCallback(() => {
    const t = tabsRef.current.find((x) => x.id === activeId);
    if (t?.kind === "terminal" && leafIds(t.paneTree).length > 1) {
      closeActivePane(activeId);
      return;
    }
    void handleClose(activeId);
  }, [activeId, closeActivePane, handleClose, tabsRef]);

  const shortcutHandlers = useMemo<ShortcutHandlers>(
    () => ({
      "commandPalette.open": () => openCommandPalette("commands"),
      "commandPalette.content": () => openCommandPalette("content"),
      "tab.new": openNewTab,
      "tab.newBlock": openNewBlockTab,
      "tab.newPrivate": openNewPrivateTab,
      "tab.newPreview": () => openPreviewTab(""),
      "tab.newEditor": () => setNewEditorOpen(true),
      "tab.close": handleCloseTabOrPane,
      "tab.next": () => stepSwitcher(1),
      "tab.prev": () => stepSwitcher(-1),
      "tab.selectByIndex": (e) =>
        selectByIndex(
          parseInt(e.key, 10) - 1,
          activeSpaceId ?? DEFAULT_SPACE_ID,
        ),
      "space.next": () => cycleSpace(1),
      "space.prev": () => cycleSpace(-1),
      "space.overview": () => setSwitcherOpen(true),
      "pane.splitRight": () => splitActivePaneInActiveTab("row"),
      "pane.splitDown": () => splitActivePaneInActiveTab("col"),
      "pane.focusNext": () => focusNextPaneInTab(activeId, 1),
      "pane.focusPrev": () => focusNextPaneInTab(activeId, -1),
      "pane.swapLeft": () => swapActivePane("left"),
      "pane.swapRight": () => swapActivePane("right"),
      "pane.swapUp": () => swapActivePane("up"),
      "pane.swapDown": () => swapActivePane("down"),
      "pane.source": toggleSourceControl,
      "terminal.clear": () => {
        clearFocusedTerminal();
      },
      "terminal.toggleInput": () =>
        window.dispatchEvent(new CustomEvent(TOGGLE_BLOCK_INPUT_EVENT)),
      "blocks.prev": () => navigateFocusedBlocks(-1),
      "blocks.next": () => navigateFocusedBlocks(1),
      "search.focus": () => {
        const editor = editorRefs.current.get(activeId);
        if (editor) editor.openSearch();
        else searchInlineRef.current?.focus();
      },
      "ai.toggle": togglePanelAndFocus,
      "ai.toggleMini": () => {
        if (!hasComposer) {
          void openSettingsWindow("models");
          return;
        }
        toggleMini();
      },
      "ai.askSelection": askFromSelection,
      "agent.focusAttention": () => {
        const t = nextAttentionTarget();
        if (t) activateAgentTarget(t.tabId, t.leafId);
      },
      "settings.open": () => void openSettingsWindow(),
      "sidebar.toggle": toggleSidebar,
      "explorer.focus": toggleExplorerFocus,
      "view.zoomIn": zoomIn,
      "view.zoomOut": zoomOut,
      "view.zoomReset": zoomReset,
      "view.zenMode": () => setZenMode((v) => !v),
      "editor.undo": () => editorRefs.current.get(activeId)?.undo(),
      "editor.redo": () => editorRefs.current.get(activeId)?.redo(),
      "editor.aiComplete": () =>
        editorRefs.current.get(activeId)?.triggerAiComplete(),
      "editor.codeComplete": () =>
        editorRefs.current.get(activeId)?.triggerCodeComplete(),
    }),
    [
      activeId,
      openCommandPalette,
      stepSwitcher,
      cycleSpace,
      handleCloseTabOrPane,
      openNewTab,
      openNewBlockTab,
      openNewPrivateTab,
      openPreviewTab,
      setNewEditorOpen,
      setSwitcherOpen,
      setZenMode,
      activeSpaceId,
      selectByIndex,
      splitActivePaneInActiveTab,
      focusNextPaneInTab,
      swapActivePane,
      toggleSourceControl,
      hasComposer,
      togglePanelAndFocus,
      toggleMini,
      askFromSelection,
      toggleSidebar,
      toggleExplorerFocus,
      zoomIn,
      zoomOut,
      zoomReset,
      activateAgentTarget,
      editorRefs,
      searchInlineRef,
    ],
  );

  const shortcutsDisabled = useCallback(
    (id: ShortcutId, e: KeyboardEvent) => {
      const target = (e.target as HTMLElement | null) ?? document.activeElement;
      return isShortcutDisabledForContext(id, {
        activeTab,
        inTerminal: isTerminalSurfaceTarget(target),
        shiftKey: e.shiftKey,
        captureActiveSelection,
      });
    },
    [activeTab, captureActiveSelection],
  );

  useGlobalShortcuts(shortcutHandlers, { isDisabled: shortcutsDisabled });

  const commandPaletteItems = useMemo(
    () =>
      commandPaletteOpen
        ? createCommandItems({
            tabs,
            activeId,
            searchTarget,
            explorerRoot,
            home,
            openNewTab,
            openNewBlock: openNewBlockTab,
            openNewPrivate: openNewPrivateTab,
            openNewEditor: () => setNewEditorOpen(true),
            openNewPreview: () => openPreviewTab(""),
            openGitGraph: openGitGraphFromContext,
            toggleSourceControl,
            closeActiveTabOrPane: handleCloseTabOrPane,
            splitPaneRight: () => splitActivePaneInActiveTab("row"),
            splitPaneDown: () => splitActivePaneInActiveTab("col"),
            focusSearch: () => searchInlineRef.current?.focus(),
            focusExplorerSearch: () => explorerRef.current?.focusSearch(),
            toggleSidebar,
            toggleAi: togglePanelAndFocus,
            askAiSelection: askFromSelection,
            openSettings: () => void openSettingsWindow(),
            openKeyboardShortcuts: () => void openSettingsWindow("shortcuts"),
            spaces: useSpaces.getState().spaces,
            activeSpaceId,
            openSpacesOverview: () => setSwitcherOpen(true),
            newSpace: () => void handleNewSpace(),
            switchSpace: (id) => useSpaces.getState().setActive(id),
          })
        : [],
    [
      commandPaletteOpen,
      tabs,
      activeId,
      searchTarget,
      explorerRoot,
      home,
      openNewTab,
      openNewBlockTab,
      openNewPrivateTab,
      openPreviewTab,
      setNewEditorOpen,
      setSwitcherOpen,
      openGitGraphFromContext,
      toggleSourceControl,
      handleCloseTabOrPane,
      splitActivePaneInActiveTab,
      toggleSidebar,
      togglePanelAndFocus,
      askFromSelection,
      activeSpaceId,
      handleNewSpace,
      searchInlineRef,
      explorerRef,
    ],
  );

  return {
    commandPaletteOpen,
    setCommandPaletteOpen,
    paletteInitialMode,
    openCommandPalette,
    commandPaletteItems,
  };
}
