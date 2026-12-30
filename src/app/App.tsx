import {
  ResizableHandle,
  ResizablePanel,
  ResizablePanelGroup,
} from "@/components/ui/resizable";
import { TooltipProvider } from "@/components/ui/tooltip";
import { useAiLiveBridge } from "@/features/ai";
import { AiComposerProvider } from "@/features/ai/lib/composer";
import { useApplyEditorFontSize, useEditorFileSync } from "@/features/editor";
import { useSourceControlContext } from "@/features/git";
import { openSettingsWindow } from "@/features/settings/openSettingsWindow";
import { usePreferencesStore } from "@/features/settings/preferences";
import {
  clearFocusedTerminal,
  findLeafCwd,
  useTerminalBlobPaste,
  useTerminalFileDrop,
  writeToSession,
} from "@/features/terminal";
import { VoicePttButton } from "@/features/voice/VoicePttButton";
import { useWorkspaceEnvStore } from "@/features/workspace";
import { getLaunchDir } from "@/lib/launchDir";
import { useZoom } from "@/lib/useZoom";
import { parentDir } from "@/features/explorer/lib/watch";
import { Header } from "@/shell/header";
import {
  SIDEBAR_MAX_WIDTH,
  SIDEBAR_MIN_WIDTH,
  useSidebarPanel,
} from "@/shell/sidebar";
import { SpaceSwitcher, useSpaces } from "@/shell/spaces";
import { StatusBar } from "@/shell/statusbar";
import { useTabs, useWindowTitle, useWorkspaceCwd } from "@/shell/tabs";
import { ThemeProvider, useThemeFileEditing } from "@/shell/theme";
import { isTauri } from "@tauri-apps/api/core";
import { useCallback, useMemo, useRef, useState } from "react";
import { AppOverlays } from "./components/AppOverlays";
import { SidebarHost } from "./components/SidebarHost";
import { WorkspaceInputBar } from "./components/WorkspaceInputBar";
import { WorkspaceSurface } from "./components/WorkspaceSurface";
import { useAppAiControls } from "./hooks/useAppAiControls";
import { useAppCloseGuard } from "./hooks/useAppCloseGuard";
import { useAppFileActions } from "./hooks/useAppFileActions";
import { useAppShortcuts } from "./hooks/useAppShortcuts";
import { useSpacesCoordination } from "./hooks/useSpacesCoordination";
import { useSurfaceHandles } from "./hooks/useSurfaceHandles";
import { useTabCloseGuards } from "./hooks/useTabCloseGuards";
import { useWorkspaceSwitcher } from "./hooks/useWorkspaceSwitcher";

export default function App() {
  const {
    tabs,
    activeId,
    setActiveId,
    allocId,
    replaceTabs,
    moveTabToSpace,
    reorderTab,
    reorderTabByGap,
    newTabInSpace,
    removeTabsForSpace,
    markBooted,
    setActiveSpaceForNewTabs,
    newTab,
    attachTab,
    newBlockTab,
    newAgentTab,
    newAgentGroupTab,
    newPrivateTab,
    openFileTab,
    pinTab,
    newPreviewTab,
    openDesktopTab,
    newMarkdownTab,
    setMarkdownView,
    setOverrideLanguage,
    openAiDiffTab,
    closeAiDiffTab,
    openGitDiffTab,
    openCommitHistoryTab,
    openCommitFileDiffTab,
    closeTab,
    updateTab,
    selectByIndex,
    setLeafCwd,
    focusPane,
    focusNextPaneInTab,
    swapActivePaneInDirection,
    splitActivePane,
    closeActivePane,
    closePaneByLeaf,
    resetWorkspace,
  } = useTabs(getLaunchDir() ? { cwd: getLaunchDir() } : undefined);

  // Mirror `tabs` into a ref so deferred callbacks read latest pane state.
  const tabsRef = useRef(tabs);
  tabsRef.current = tabs;

  const activeTab = tabs.find((t) => t.id === activeId);
  const activeTerminalTab = useMemo(() => {
    const t = tabs.find((x) => x.id === activeId);
    return t?.kind === "terminal" ? t : null;
  }, [tabs, activeId]);
  const activeLeafId = activeTerminalTab?.activeLeafId ?? null;
  const isTerminalTab = activeTab?.kind === "terminal";
  const isBlockTab = activeTerminalTab?.blocks === true;
  const isEditorTab = activeTab?.kind === "editor";
  const isGitHistoryTab = activeTab?.kind === "git-history";
  const activeTerminalLeafCwd =
    activeTab?.kind === "terminal"
      ? (findLeafCwd(activeTab.paneTree, activeTab.activeLeafId) ??
        activeTab.cwd ??
        null)
      : null;

  const { zoomIn, zoomOut, zoomReset } = useZoom();
  useApplyEditorFontSize();
  const terminalPathDropTarget = useTerminalFileDrop();
  useTerminalBlobPaste(activeLeafId);

  const {
    terminalRefs,
    editorRefs,
    explorerRef,
    searchInlineRef,
    clearWorkspaceState,
    handleSearchReady,
    disposeTab,
    openContentHit,
    registerTerminalHandle,
    registerEditorHandle,
    registerPreviewHandle,
    setGitHistoryHandle,
    captureActiveSelection,
    sendCd,
    cdInNewTab,
    openPreviewTab,
    swapActivePane,
    searchTarget,
    insertHistoryCommand,
  } = useSurfaceHandles({
    tabs,
    tabsRef,
    activeId,
    activeLeafId,
    isTerminalTab,
    isEditorTab,
    isGitHistoryTab,
    closeTab,
    newTab,
    newPreviewTab,
    openFileTab,
    swapActivePaneInDirection,
  });

  const workspaceEnv = useWorkspaceEnvStore((s) => s.env);
  const setWorkspaceEnv = useWorkspaceEnvStore((s) => s.setEnv);
  const {
    home,
    launchCwd,
    launchCwdResolved,
    switchWorkspace,
    adoptWorkspaceEnv,
  } = useWorkspaceSwitcher({
    tabsRef,
    workspaceEnv,
    setWorkspaceEnv,
    resetWorkspace,
    clearWorkspaceState,
  });

  const {
    activeSpaceId,
    activeSpaceRoot,
    spaceTabs,
    switcherOpen,
    setSwitcherOpen,
    switcherState,
    stepSwitcher,
    cycleSpace,
    activateAgentTarget,
    handleWorkspaceChange,
    handleNewSpace,
    handleDeleteSpace,
    handleMoveTab,
    handleReorderTab,
    handleNewTabInSpace,
    jumpToTab,
    handlePushSpaces,
    handlePullSpaces,
    getVoiceSnapshot,
  } = useSpacesCoordination({
    tabs,
    tabsRef,
    activeId,
    setActiveId,
    activeLeafId,
    activeCwd: activeTerminalLeafCwd,
    home,
    launchCwd,
    launchCwdResolved,
    workspaceEnv,
    allocId,
    replaceTabs,
    markBooted,
    setActiveSpaceForNewTabs,
    adoptWorkspaceEnv,
    switchWorkspace,
    newTab,
    removeTabsForSpace,
    moveTabToSpace,
    reorderTab,
    newTabInSpace,
    focusPane,
  });

  const {
    sidebarRef,
    sidebarWidthRef,
    sidebarView,
    initialSidebarCollapsed,
    sidebarCollapsed,
    persistSidebarView,
    persistSidebarCollapsed,
    toggleSidebar,
    cycleSidebarView,
    persistSidebarWidth,
    toggleExplorerFocus,
  } = useSidebarPanel(explorerRef);

  const [newEditorOpen, setNewEditorOpen] = useState(false);
  const [zenMode, setZenMode] = useState(false);

  const {
    miniPresence,
    openMini,
    toggleMini,
    panelOpen,
    setLive,
    respondToApproval,
    hasComposer,
    keysLoaded,
    togglePanelAndFocus,
    handleAttachFileToAgent,
    askFromSelection,
    onActivateLocalAgent,
    askPopup,
    setAskPopup,
    onAskFromSelection,
    askPresence,
  } = useAppAiControls({ activeTab, captureActiveSelection });

  useEditorFileSync({ tabs, tabsRef, editorRefs });
  useThemeFileEditing({ tabsRef, openFileTab });

  const { explorerRoot, inheritedCwdForNewTab } = useWorkspaceCwd(
    activeTab,
    tabs,
    launchCwd ?? home,
  );
  useWindowTitle(activeTab, explorerRoot);

  const {
    pendingCloseTab,
    pendingTerminalCloseTab,
    pendingDeleteTabs,
    handleClose,
    confirmClose,
    cancelClose,
    confirmTerminalClose,
    cancelTerminalClose,
    confirmDeleteClose,
    cancelDeleteClose,
    handlePathDeleted,
  } = useTabCloseGuards({ tabs, disposeTab });

  const { pendingAppClose, confirmAppClose, cancelAppClose } =
    useAppCloseGuard(tabsRef);

  const {
    detachedSessions,
    dismissDetachedSessions,
    handleAttachSession,
    handleKillSession,
    launchAgentGroup,
    handleOpenFile,
    handlePathRenamed,
    handleTerminalCwd,
    handleFocusLeaf,
    handleLeafExit,
    handlePreviewUrl,
    handleEditorDirty,
    handleRenameTab,
    activeFilePath,
    explorerActiveFilePath,
  } = useAppFileActions({
    tabs,
    tabsRef,
    activeId,
    activeTab,
    inheritedCwdForNewTab,
    newAgentGroupTab,
    openFileTab,
    newMarkdownTab,
    updateTab,
    setLeafCwd,
    focusPane,
    closePaneByLeaf,
    attachTab,
  });

  const { sourceControl, toggleSourceControl, openGitGraphFromContext } =
    useSourceControlContext({
      activeTab,
      tabs,
      activeTerminalLeafCwd,
      explorerRoot,
      launchCwd,
      launchCwdResolved,
      home,
      sidebarView,
      cycleSidebarView,
      openCommitHistoryTab,
    });
  const explorerGitDecorations = usePreferencesStore(
    (s) => s.explorerGitDecorations,
  );

  const previewHtml = isTauri()
    ? undefined
    : (path: string) => {
        const existing = spaceTabs.find(
          (t) => t.kind === "preview" && t.file?.path === path,
        );
        if (existing) {
          setActiveId(existing.id);
          return;
        }
        const root =
          explorerRoot && path.startsWith(`${explorerRoot.replace(/\/$/, "")}/`)
            ? explorerRoot
            : parentDir(path);
        newPreviewTab("", { path, root });
      };

  const openNewTab = useCallback(
    () => newTab(inheritedCwdForNewTab()),
    [newTab, inheritedCwdForNewTab],
  );
  const openNewPrivateTab = useCallback(
    () => newPrivateTab(inheritedCwdForNewTab()),
    [newPrivateTab, inheritedCwdForNewTab],
  );
  const openNewBlockTab = useCallback(
    () => newBlockTab(inheritedCwdForNewTab()),
    [newBlockTab, inheritedCwdForNewTab],
  );

  const {
    commandPaletteOpen,
    setCommandPaletteOpen,
    paletteInitialMode,
    openCommandPalette,
    commandPaletteItems,
  } = useAppShortcuts({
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
  });

  useAiLiveBridge({
    setLive,
    activeId,
    tabs,
    explorerRoot,
    launchCwd,
    home,
    openPreviewTab,
    newAgentTab,
    terminalRefs,
  });

  const spaceSwitcher = (
    <SpaceSwitcher
      open={switcherOpen}
      onOpenChange={setSwitcherOpen}
      tabs={tabs}
      onNewSpace={() => void handleNewSpace()}
      onDeleteSpace={handleDeleteSpace}
      onNewTabInSpace={handleNewTabInSpace}
      onJumpTab={jumpToTab}
      onCloseTab={handleClose}
      onMoveTabToSpace={handleMoveTab}
      onReorderTab={handleReorderTab}
      onReorderSpaces={(ids) => useSpaces.getState().reorder(ids)}
      onPushSpaces={isTauri() ? undefined : handlePushSpaces}
      onPullSpaces={isTauri() ? undefined : handlePullSpaces}
    />
  );

  const shell = (
    <ThemeProvider>
      <TooltipProvider>
        <div className="fixed inset-0 flex h-dvh flex-col overflow-hidden bg-background text-foreground">
          {!zenMode && (
            <Header
              tabs={spaceTabs}
              activeId={activeId}
              onSelect={setActiveId}
              onNew={openNewTab}
              detachedSessions={detachedSessions}
              onAttachSession={handleAttachSession}
              onNewBlock={openNewBlockTab}
              onNewPrivate={openNewPrivateTab}
              onNewPreview={() => openPreviewTab("")}
              onNewDesktop={openDesktopTab}
              onNewEditor={() => setNewEditorOpen(true)}
              onNewGitGraph={openGitGraphFromContext}
              onLaunchAgents={launchAgentGroup}
              onClose={handleClose}
              onPin={pinTab}
              onRename={handleRenameTab}
              onReorder={reorderTabByGap}
              onToggleSidebar={toggleSidebar}
              onOpenCommandPalette={() => openCommandPalette("commands")}
              onActivateAgent={activateAgentTarget}
              onActivateLocalAgent={onActivateLocalAgent}
              onOpenSettings={() => void openSettingsWindow()}
              voiceControl={
                <VoicePttButton
                  getSnapshot={getVoiceSnapshot}
                  onSwitchSpace={(spaceId) =>
                    useSpaces.getState().setActive(spaceId)
                  }
                  onSwitchTab={(tabId) => setActiveId(tabId)}
                  onWriteTerminal={(leafId, data) =>
                    writeToSession(leafId, data)
                  }
                  onClearTerminal={() => clearFocusedTerminal()}
                />
              }
              spaceSwitcher={spaceSwitcher}
              searchTarget={searchTarget}
              searchRef={searchInlineRef}
              onOverrideLanguage={setOverrideLanguage}
            />
          )}

          <main className="zoom-content flex min-h-0 flex-1 flex-col">
            <ResizablePanelGroup
              orientation="horizontal"
              className="min-h-0 flex-1"
            >
              <ResizablePanel
                id="sidebar"
                panelRef={sidebarRef}
                defaultSize={
                  initialSidebarCollapsed
                    ? "0px"
                    : `${sidebarWidthRef.current}px`
                }
                minSize={`${SIDEBAR_MIN_WIDTH}px`}
                maxSize={`${SIDEBAR_MAX_WIDTH}px`}
                collapsible
                collapsedSize={0}
                onResize={(size) => {
                  if (size.inPixels > 0) persistSidebarWidth(size.inPixels);
                  persistSidebarCollapsed(size.inPixels <= 0);
                }}
              >
                <SidebarHost
                  sidebarView={sidebarView}
                  sidebarCollapsed={sidebarCollapsed}
                  explorerRef={explorerRef}
                  explorerRoot={explorerRoot}
                  explorerGitDecorations={explorerGitDecorations}
                  explorerActiveFilePath={explorerActiveFilePath}
                  activeSpaceRoot={activeSpaceRoot}
                  sourceControl={sourceControl}
                  pathDropTarget={terminalPathDropTarget}
                  onSelectView={persistSidebarView}
                  onOpenFile={handleOpenFile}
                  onPreviewHtml={previewHtml}
                  onPathRenamed={handlePathRenamed}
                  onPathDeleted={handlePathDeleted}
                  onRevealInTerminal={cdInNewTab}
                  onAttachToAgent={handleAttachFileToAgent}
                  onAttachSession={handleAttachSession}
                  onOpenGitDiff={openGitDiffTab}
                  onOpenGitGraph={openGitGraphFromContext}
                />
              </ResizablePanel>
              <ResizableHandle withHandle />
              <ResizablePanel id="workspace" defaultSize="78%" minSize="30%">
                <div className="flex h-full min-h-0 flex-col">
                  <div className="relative min-h-0 flex-1">
                    <WorkspaceSurface
                      tabs={tabs}
                      activeId={activeId}
                      activeTab={activeTab}
                      registerTerminalHandle={registerTerminalHandle}
                      onSearchReady={handleSearchReady}
                      onCwd={handleTerminalCwd}
                      onExit={handleLeafExit}
                      onFocusLeaf={handleFocusLeaf}
                      onAttachSession={handleAttachSession}
                      onKillSession={handleKillSession}
                      detachedSessions={detachedSessions}
                      onDismissSessions={dismissDetachedSessions}
                      registerEditorHandle={registerEditorHandle}
                      onEditorDirtyChange={handleEditorDirty}
                      onEditorCloseTab={disposeTab}
                      registerPreviewHandle={registerPreviewHandle}
                      onPreviewUrlChange={handlePreviewUrl}
                      onAiDiffAccept={(id) => respondToApproval(id, true)}
                      onAiDiffReject={(id) => respondToApproval(id, false)}
                      onOpenCommitFile={openCommitFileDiffTab}
                      onGitHistorySearchHandle={setGitHistoryHandle}
                      onPreviewHtml={previewHtml}
                      onSetMarkdownView={setMarkdownView}
                    />
                  </div>

                  <WorkspaceInputBar
                    isBlockTab={isBlockTab}
                    isTerminalTab={isTerminalTab}
                    activeLeafId={activeLeafId}
                    cwd={activeTerminalLeafCwd}
                    home={home}
                    hasComposer={hasComposer}
                    panelOpen={panelOpen}
                    keysLoaded={keysLoaded}
                    onConnect={() => void openSettingsWindow("models")}
                  />
                </div>
              </ResizablePanel>
            </ResizablePanelGroup>
          </main>

          {!zenMode && (
            <StatusBar
              cwd={activeTerminalLeafCwd}
              filePath={activeFilePath}
              home={home}
              onCd={sendCd}
              onWorkspaceChange={handleWorkspaceChange}
              onOpenMini={openMini}
              onOpenAi={togglePanelAndFocus}
              hasComposer={hasComposer}
              privateActive={
                activeTab?.kind === "terminal" && activeTab.private === true
              }
              isTerminal={activeTab?.kind === "terminal"}
              onToggleKeyboard={() => {
                if (activeTab?.kind === "terminal" && activeLeafId !== null) {
                  terminalRefs.current.get(activeLeafId)?.focus();
                }
              }}
            />
          )}

          <AppOverlays
            tabs={tabs}
            spaceTabs={spaceTabs}
            activeId={activeId}
            explorerRoot={explorerRoot}
            home={home}
            hasComposer={hasComposer}
            miniPresence={miniPresence}
            askPresence={askPresence}
            askPopup={askPopup}
            onAskFromSelection={onAskFromSelection}
            onDismissAskPopup={() => setAskPopup(null)}
            onActivateAgent={activateAgentTarget}
            openAiDiffTab={openAiDiffTab}
            closeAiDiffTab={closeAiDiffTab}
            switcherState={switcherState}
            commandPaletteOpen={commandPaletteOpen}
            onCommandPaletteOpenChange={setCommandPaletteOpen}
            paletteInitialMode={paletteInitialMode}
            commandPaletteItems={commandPaletteItems}
            onOpenContentHit={openContentHit}
            insertHistoryCommand={insertHistoryCommand}
            newEditorOpen={newEditorOpen}
            onNewEditorOpenChange={setNewEditorOpen}
            onOpenCreatedFile={(path) => openFileTab(path)}
            closeDialogs={{
              pendingCloseTab,
              onCancelClose: cancelClose,
              onConfirmClose: confirmClose,
              pendingTerminalCloseTab,
              onCancelTerminalClose: cancelTerminalClose,
              onConfirmTerminalClose: confirmTerminalClose,
              pendingDeleteTabs,
              onCancelDeleteClose: cancelDeleteClose,
              onConfirmDeleteClose: confirmDeleteClose,
              pendingAppClose,
              onCancelAppClose: cancelAppClose,
              onConfirmAppClose: confirmAppClose,
            }}
          />
        </div>
      </TooltipProvider>
    </ThemeProvider>
  );

  return <AiComposerProvider>{shell}</AiComposerProvider>;
}
