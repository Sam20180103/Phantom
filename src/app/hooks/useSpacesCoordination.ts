import type { VoiceContextSnapshot } from "@/features/voice/VoicePttButton";
import type { WorkspaceEnv } from "@/features/workspace";
import {
  applySpacesSnapshot,
  buildSpacesSnapshot,
  pullSpacesFromServer,
  pushSpacesToServer,
  useSpacePersistence,
  useSpaces,
  useSpacesBoot,
} from "@/shell/spaces";
import { type Tab, useTabSwitcher } from "@/shell/tabs";
import { DEFAULT_SPACE_ID } from "@/shell/tabs/lib/useTabs";
import {
  type RefObject,
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { toast } from "sonner";

type Params = {
  tabs: Tab[];
  tabsRef: RefObject<Tab[]>;
  activeId: number;
  setActiveId: (id: number) => void;
  activeLeafId: number | null;
  activeCwd: string | null;
  home: string | null;
  launchCwd: string | null;
  launchCwdResolved: boolean;
  workspaceEnv: WorkspaceEnv;
  allocId: () => number;
  replaceTabs: (tabs: Tab[], activeId: number) => void;
  markBooted: () => void;
  setActiveSpaceForNewTabs: (spaceId: string) => void;
  adoptWorkspaceEnv: (env: WorkspaceEnv) => Promise<string | null>;
  switchWorkspace: (env: WorkspaceEnv) => Promise<boolean>;
  newTab: (cwd?: string) => number;
  removeTabsForSpace: (
    removedSpaceId: string,
    fallbackSpaceId: string,
    fallbackCwd?: string,
  ) => void;
  moveTabToSpace: (tabId: number, targetSpaceId: string) => boolean;
  reorderTab: (
    tabId: number,
    targetTabId: number,
    edge: "top" | "bottom",
  ) => boolean;
  newTabInSpace: (spaceId: string, cwd?: string) => number;
  focusPane: (tabId: number, leafId: number) => void;
};

export function useSpacesCoordination({
  tabs,
  tabsRef,
  activeId,
  setActiveId,
  activeLeafId,
  activeCwd,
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
}: Params) {
  const activeSpaceId = useSpaces((s) => s.activeId);
  const spacesHydrated = useSpaces((s) => s.hydrated);
  // `.phantom/agents.yaml` is anchored at the space's project root, not the
  // last terminal cwd, so orchestration panels resolve against it first.
  const activeSpaceRoot = useSpaces(
    (s) => s.spaces.find((sp) => sp.id === s.activeId)?.root ?? null,
  );

  const handleWorkspaceChange = useCallback(
    async (env: WorkspaceEnv) => {
      const switched = await switchWorkspace(env);
      if (switched && activeSpaceId) {
        useSpaces.getState().setEnv(activeSpaceId, env);
      }
    },
    [switchWorkspace, activeSpaceId],
  );

  useSpacesBoot({
    ready: launchCwdResolved,
    launchCwd,
    home,
    allocId,
    replaceTabs,
    markBooted,
    setActiveSpaceForNewTabs,
    adoptWorkspaceEnv,
  });

  useSpacePersistence({
    tabs,
    activeId,
    activeSpaceId: activeSpaceId ?? DEFAULT_SPACE_ID,
    enabled: spacesHydrated,
  });

  const prevSpaceRef = useRef(activeSpaceId);
  const lastVisitedSpaceRef = useRef<string | null>(null);
  const prevTabIdRef = useRef<number>(activeId);
  const lastVisitedTabIdRef = useRef<number | null>(null);

  useEffect(() => {
    const prev = prevTabIdRef.current;
    prevTabIdRef.current = activeId;
    if (prev !== activeId) lastVisitedTabIdRef.current = prev;
  }, [activeId]);

  useEffect(() => {
    if (!spacesHydrated || !activeSpaceId) return;
    setActiveSpaceForNewTabs(activeSpaceId);
    const prev = prevSpaceRef.current;
    prevSpaceRef.current = activeSpaceId;
    if (prev === null || prev === activeSpaceId) return;
    lastVisitedSpaceRef.current = prev;
    const meta = useSpaces
      .getState()
      .spaces.find((s) => s.id === activeSpaceId);
    if (meta) void adoptWorkspaceEnv(meta.env);
    const inSpace = tabsRef.current.filter((t) => t.spaceId === activeSpaceId);
    if (inSpace.length === 0) return;
    // Keep the active tab if it already belongs to the newly active space.
    if (inSpace.some((t) => t.id === activeId)) return;
    setActiveId(inSpace[inSpace.length - 1].id);
  }, [
    activeSpaceId,
    activeId,
    spacesHydrated,
    setActiveSpaceForNewTabs,
    setActiveId,
    adoptWorkspaceEnv,
    tabsRef,
  ]);

  const [switcherOpen, setSwitcherOpen] = useState(false);

  const spaceTabs = useMemo(
    () => tabs.filter((t) => t.spaceId === (activeSpaceId ?? DEFAULT_SPACE_ID)),
    [tabs, activeSpaceId],
  );

  // Most-recently-used tab ids, pruned to live tabs, driving Ctrl+Tab recency.
  const mruRef = useRef<number[]>([activeId]);
  useEffect(() => {
    mruRef.current = [
      activeId,
      ...mruRef.current.filter((id) => id !== activeId),
    ];
  }, [activeId]);
  useEffect(() => {
    const live = new Set(tabs.map((t) => t.id));
    mruRef.current = mruRef.current.filter((id) => live.has(id));
  }, [tabs]);

  const getSwitcherOrder = useCallback(() => {
    const space = activeSpaceId ?? DEFAULT_SPACE_ID;
    const inSpace = tabsRef.current
      .filter((t) => t.spaceId === space)
      .map((t) => t.id);
    const present = new Set(inSpace);
    const ordered = mruRef.current.filter((id) => present.has(id));
    for (const id of inSpace) if (!ordered.includes(id)) ordered.push(id);
    return [activeId, ...ordered.filter((id) => id !== activeId)];
  }, [activeId, activeSpaceId, tabsRef]);

  const { state: switcherState, step: stepSwitcher } = useTabSwitcher({
    getOrder: getSwitcherOrder,
    onCommit: (id) => {
      if (tabsRef.current.some((t) => t.id === id)) setActiveId(id);
    },
  });

  const cycleSpace = useCallback((delta: 1 | -1) => {
    const { spaces, activeId: sid, setActive } = useSpaces.getState();
    if (spaces.length < 2) return;
    const idx = spaces.findIndex((s) => s.id === sid);
    const next = (idx + delta + spaces.length) % spaces.length;
    setActive(spaces[next].id);
  }, []);

  const activateAgentTarget = useCallback(
    (tabId: number, leafId: number) => {
      const space = tabsRef.current.find((t) => t.id === tabId)?.spaceId;
      if (space && space !== useSpaces.getState().activeId) {
        useSpaces.getState().setActive(space);
      }
      setActiveId(tabId);
      focusPane(tabId, leafId);
    },
    [setActiveId, focusPane, tabsRef],
  );

  const handleNewSpace = useCallback(() => {
    const { spaces, create, setActive } = useSpaces.getState();
    const meta = create({
      name: `Space ${spaces.length + 1}`,
      root: activeCwd ?? home ?? null,
      env: workspaceEnv,
    });
    setActiveSpaceForNewTabs(meta.id);
    newTab(activeCwd ?? undefined);
    setActive(meta.id);
    return meta.id;
  }, [activeCwd, home, workspaceEnv, newTab, setActiveSpaceForNewTabs]);

  const handleDeleteSpace = useCallback(
    (id: string) => {
      const nextSpaceId = useSpaces.getState().remove(id);
      if (!nextSpaceId) return;
      const root = useSpaces
        .getState()
        .spaces.find((s) => s.id === nextSpaceId)?.root;
      removeTabsForSpace(id, nextSpaceId, root ?? undefined);
    },
    [removeTabsForSpace],
  );

  const handleMoveTab = useCallback(
    (tabId: number, targetSpaceId: string) => {
      if (moveTabToSpace(tabId, targetSpaceId)) {
        useSpaces.getState().setActive(targetSpaceId);
      }
    },
    [moveTabToSpace],
  );

  const handleReorderTab = useCallback(
    (tabId: number, targetTabId: number, edge: "top" | "bottom") => {
      if (reorderTab(tabId, targetTabId, edge)) {
        const target = tabsRef.current.find((x) => x.id === targetTabId);
        if (target) useSpaces.getState().setActive(target.spaceId);
      }
    },
    [reorderTab, tabsRef],
  );

  const handleNewTabInSpace = useCallback(
    (spaceId: string) => {
      const root = useSpaces
        .getState()
        .spaces.find((s) => s.id === spaceId)?.root;
      newTabInSpace(spaceId, root ?? undefined);
    },
    [newTabInSpace],
  );

  const jumpToTab = useCallback(
    (tabId: number) => {
      const t = tabsRef.current.find((x) => x.id === tabId);
      if (!t) return;
      setActiveId(tabId);
      useSpaces.getState().setActive(t.spaceId);
      setSwitcherOpen(false);
    },
    [setActiveId, tabsRef],
  );

  const handlePushSpaces = useCallback(async () => {
    try {
      const {
        spaces,
        activeId: curSpaceId,
        initialActiveIndex,
      } = useSpaces.getState();
      const snapshot = buildSpacesSnapshot(
        spaces,
        tabsRef.current,
        activeId,
        curSpaceId,
        initialActiveIndex,
      );
      await pushSpacesToServer(snapshot);
      toast.success("Spaces pushed to server");
    } catch (e) {
      toast.error("Failed to push spaces", {
        description: e instanceof Error ? e.message : String(e),
      });
    }
  }, [activeId, tabsRef]);

  const handlePullSpaces = useCallback(async () => {
    try {
      const record = await pullSpacesFromServer();
      if (!record) {
        toast.info("No spaces saved on server yet");
        return;
      }
      await applySpacesSnapshot(record.snapshot, {
        currentTabs: tabsRef.current,
        launchCwd,
        home,
        allocId,
        replaceTabs,
        setActiveSpaceForNewTabs,
        adoptWorkspaceEnv,
      });
      setSwitcherOpen(false);
      toast.success("Spaces updated from server");
    } catch (e) {
      toast.error("Failed to pull spaces", {
        description: e instanceof Error ? e.message : String(e),
      });
    }
  }, [
    launchCwd,
    home,
    allocId,
    replaceTabs,
    setActiveSpaceForNewTabs,
    adoptWorkspaceEnv,
    tabsRef,
  ]);

  const getVoiceSnapshot = useCallback((): VoiceContextSnapshot => {
    const { spaces, activeId: sid } = useSpaces.getState();
    const curSpace = sid ?? DEFAULT_SPACE_ID;
    const curTabs = tabsRef.current.filter((t) => t.spaceId === curSpace);
    return {
      spaces: spaces.slice(0, 10).map((s, i) => ({
        slot: `S${i}`,
        label: s.name,
        aliases: [],
        spaceId: s.id,
      })),
      activeSpaceId: sid,
      prevSpaceId: lastVisitedSpaceRef.current,
      tabs: curTabs.map((t, idx) => ({
        idx,
        kind: t.kind === "terminal" ? "shell" : t.kind,
        name: t.kind === "terminal" ? t.customTitle || t.title : t.title,
        busy: false,
        tabId: t.id,
      })),
      activeTabId: activeId,
      prevTabId: lastVisitedTabIdRef.current,
      activeLeafId,
    };
  }, [activeId, activeLeafId, tabsRef]);

  return {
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
  };
}
