import {
  type AgentLaunchRequest,
  findAgentLauncher,
  validateAgentLaunchCommand,
} from "@/features/agents";
import { native } from "@/features/ai/lib/native";
import {
  hasLeaf,
  leafIds,
  leafSessionNames,
  ptyIdForLeaf,
  useAgentActivityStore,
  useDetachedSessions,
  whenSessionReady,
  writeToSession,
} from "@/features/terminal";
import { killPtySession } from "@/features/terminal/lib/pty-bridge";
import { consumeLaunchFiles } from "@/lib/launchDir";
import { isMarkdownPath } from "@/lib/utils";
import type { Tab, useTabs } from "@/shell/tabs";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { type RefObject, useCallback, useEffect, useMemo, useRef } from "react";

export function resolveActiveFilePath(
  activeTab: Tab | undefined,
): string | null {
  if (activeTab?.kind === "editor") return activeTab.path;
  if (activeTab?.kind === "git-diff") {
    if (/^([A-Za-z]:|\/|\\)/.test(activeTab.path)) return activeTab.path;
    const root = activeTab.repoRoot.replace(/[\\/]+$/, "");
    const rel = activeTab.path.replace(/^[\\/]+/, "");
    return `${root}/${rel}`;
  }
  if (activeTab?.kind === "git-commit-file") {
    const root = activeTab.repoRoot.replace(/[\\/]+$/, "");
    const rel = activeTab.path.replace(/^[\\/]+/, "");
    return `${root}/${rel}`;
  }
  return null;
}

export function computeRenamedEditorUpdates(
  tabs: Tab[],
  from: string,
  to: string,
): { id: number; path: string; title: string }[] {
  const updates: { id: number; path: string; title: string }[] = [];
  for (const t of tabs) {
    if (t.kind !== "editor") continue;
    if (t.path === from) {
      const i = to.lastIndexOf("/");
      updates.push({
        id: t.id,
        path: to,
        title: i === -1 ? to : to.slice(i + 1),
      });
    } else if (t.path.startsWith(`${from}/`)) {
      const newPath = `${to}${t.path.slice(from.length)}`;
      const i = newPath.lastIndexOf("/");
      updates.push({
        id: t.id,
        path: newPath,
        title: i === -1 ? newPath : newPath.slice(i + 1),
      });
    }
  }
  return updates;
}

type Params = {
  tabs: Tab[];
  tabsRef: RefObject<Tab[]>;
  activeId: number;
  activeTab: Tab | undefined;
  inheritedCwdForNewTab: () => string | undefined;
  newAgentGroupTab: ReturnType<typeof useTabs>["newAgentGroupTab"];
  openFileTab: ReturnType<typeof useTabs>["openFileTab"];
  newMarkdownTab: ReturnType<typeof useTabs>["newMarkdownTab"];
  updateTab: ReturnType<typeof useTabs>["updateTab"];
  setLeafCwd: ReturnType<typeof useTabs>["setLeafCwd"];
  focusPane: ReturnType<typeof useTabs>["focusPane"];
  closePaneByLeaf: ReturnType<typeof useTabs>["closePaneByLeaf"];
  attachTab: ReturnType<typeof useTabs>["attachTab"];
};

export function useAppFileActions({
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
}: Params) {
  // Session names this client's own tabs hold, so the banner never offers them
  // back, including cold tabs that read as unattached until first activated.
  const ownedSessions = useMemo(
    () =>
      tabs.flatMap((t) =>
        t.kind === "terminal" ? leafSessionNames(t.paneTree) : [],
      ),
    [tabs],
  );

  // Polled once here and shared between the terminal banner and tab bar.
  const {
    sessions: detachedSessions,
    refresh: refreshDetachedSessions,
    dismiss: dismissDetachedSessions,
  } = useDetachedSessions(ownedSessions);

  const handleAttachSession = useCallback(
    (name: string) => {
      attachTab(name);
      refreshDetachedSessions();
    },
    [attachTab, refreshDetachedSessions],
  );

  const handleKillSession = useCallback(
    (name: string) => {
      void killPtySession(name).then(refreshDetachedSessions);
    },
    [refreshDetachedSessions],
  );

  useEffect(() => {
    const tab = tabsRef.current.find((t) => t.id === activeId);
    if (tab?.kind !== "terminal") return;
    const ptyIds = leafIds(tab.paneTree).flatMap((leafId) => {
      const ptyId = ptyIdForLeaf(leafId);
      return ptyId === null ? [] : [ptyId];
    });
    useAgentActivityStore.getState().acknowledgeAttention(ptyIds);
  }, [activeId, tabsRef]);

  const launchAgentGroup = useCallback(
    (request: AgentLaunchRequest) => {
      const command = validateAgentLaunchCommand(request.command);
      if (!command.ok) return;
      const launcher = findAgentLauncher(request.agent);
      const title =
        request.instances === 1
          ? launcher.label
          : `${launcher.label} × ${request.instances}`;
      const { leafIds: agentLeafIds } = newAgentGroupTab(
        inheritedCwdForNewTab(),
        title,
        request.instances,
      );
      const hooksReady = launcher.supportsHooks
        ? invoke("agent_enable_hooks", {
            agent: request.agent,
          }).catch((error) => {
            console.warn(
              `[terax] could not enable ${request.agent} notifications:`,
              error,
            );
          })
        : Promise.resolve();

      for (const leafId of agentLeafIds) {
        void (async () => {
          await Promise.all([whenSessionReady(leafId), hooksReady]);
          if (!writeToSession(leafId, `${command.command}\r`)) {
            console.error(
              `[terax] agent terminal ${leafId} closed before launch`,
            );
          }
        })();
      }
    },
    [inheritedCwdForNewTab, newAgentGroupTab],
  );

  const handleOpenFile = useCallback(
    (path: string, pin?: boolean) => {
      if (isMarkdownPath(path)) newMarkdownTab(path);
      else openFileTab(path, pin ?? false);
    },
    [openFileTab, newMarkdownTab],
  );

  // "Open With" files arrive via the event (warm start) and get_launch_files
  // (cold start). openFileTab dedupes by path so neither path can double-open.
  useEffect(() => {
    let unlisten: (() => void) | undefined;
    const openAll = (paths: string[]) => {
      for (const path of paths) handleOpenFile(path, true);
    };
    (async () => {
      unlisten = await listen<string[]>("terax:open-file", (e) => {
        openAll(e.payload);
      });
      openAll(await consumeLaunchFiles());
    })();
    return () => unlisten?.();
  }, [handleOpenFile]);

  const handlePathRenamed = useCallback(
    (from: string, to: string) => {
      for (const u of computeRenamedEditorUpdates(tabs, from, to)) {
        updateTab(u.id, { path: u.path, title: u.title });
      }
    },
    [tabs, updateTab],
  );

  const authorizedCwds = useRef(new Set<string>());
  const handleTerminalCwd = useCallback(
    (leafId: number, cwd: string) => {
      setLeafCwd(leafId, cwd);
      if (cwd && !authorizedCwds.current.has(cwd)) {
        authorizedCwds.current.add(cwd);
        native.workspaceAuthorize(cwd).catch(() => {
          authorizedCwds.current.delete(cwd);
        });
      }
    },
    [setLeafCwd],
  );

  const handleFocusLeaf = useCallback(
    (tabId: number, leafId: number) => focusPane(tabId, leafId),
    [focusPane],
  );

  const handleLeafExit = useCallback(
    (leafId: number, _code: number) => {
      const all = tabsRef.current;
      const tab = all.find(
        (t) => t.kind === "terminal" && hasLeaf(t.paneTree, leafId),
      );
      if (tab?.kind !== "terminal") return;
      // Last pane of the last tab: quit instead of respawning a shell.
      if (leafIds(tab.paneTree).length === 1 && all.length === 1) {
        void getCurrentWindow().close();
      } else {
        closePaneByLeaf(leafId);
      }
    },
    [closePaneByLeaf, tabsRef],
  );

  const handlePreviewUrl = useCallback(
    (id: number, url: string) => updateTab(id, { url }),
    [updateTab],
  );

  const handleEditorDirty = useCallback(
    (id: number, dirty: boolean) => updateTab(id, { dirty }),
    [updateTab],
  );

  const handleRenameTab = useCallback(
    (id: number, title: string) => updateTab(id, { customTitle: title.trim() }),
    [updateTab],
  );

  const activeFilePath = resolveActiveFilePath(activeTab);
  const explorerActiveFilePath =
    activeTab?.kind === "editor" || activeTab?.kind === "markdown"
      ? activeTab.path
      : null;

  return {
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
  };
}
