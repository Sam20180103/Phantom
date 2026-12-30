import { native } from "@/features/ai/lib/native";
import type { Tab } from "@/shell/tabs";
import { isLeaf, leafIds, type PaneNode } from "@/features/terminal/lib/panes";
import { disposeSession } from "@/features/terminal/lib/terminalSessionApi";
import type { WorkspaceEnv } from "@/features/workspace";
import { invoke } from "@tauri-apps/api/core";
import { activeSpaceEnv, freshTabCwd } from "./activeSpace";
import {
  freshTerminalTab,
  hydrateTabs,
  isSerializableTab,
  serializeTabs,
} from "./serialize";
import {
  deleteSpaceData,
  saveActiveId,
  saveSpacesList,
  saveState,
  type SpaceMeta,
  type SpaceState,
} from "./store";
import { useSpaces } from "./useSpaces";

export type SpacesSnapshot = {
  spaces: SpaceMeta[];
  states: Record<string, SpaceState>;
};

export type ServerSpacesRecord = {
  updatedAt: number;
  snapshot: SpacesSnapshot;
};

export function buildSpacesSnapshot(
  spaces: SpaceMeta[],
  tabs: Tab[],
  activeId: number,
  activeSpaceId: string | null,
  initialActiveIndex: Record<string, number>,
): SpacesSnapshot {
  const groups = new Map<string, Tab[]>();
  for (const t of tabs) {
    const arr = groups.get(t.spaceId);
    if (arr) arr.push(t);
    else groups.set(t.spaceId, [t]);
  }
  const states: Record<string, SpaceState> = {};
  for (const sp of spaces) {
    const group = groups.get(sp.id) ?? [];
    const serialized = serializeTabs(group);
    let activeTabIndex = initialActiveIndex[sp.id] ?? 0;
    if (sp.id === activeSpaceId) {
      const idx = group
        .filter(isSerializableTab)
        .findIndex((t) => t.id === activeId);
      if (idx >= 0) activeTabIndex = idx;
    }
    states[sp.id] = { tabs: serialized, activeTabIndex };
  }
  return { spaces, states };
}

export async function pushSpacesToServer(
  snapshot: SpacesSnapshot,
): Promise<{ updatedAt: number }> {
  return invoke<{ updatedAt: number }>("spaces_sync_save", { snapshot });
}

export async function pullSpacesFromServer(): Promise<ServerSpacesRecord | null> {
  const record = await invoke<ServerSpacesRecord | null>("spaces_sync_load", {});
  if (
    !record ||
    !record.snapshot ||
    !Array.isArray(record.snapshot.spaces) ||
    record.snapshot.spaces.length === 0
  ) {
    return null;
  }
  return record;
}

function uniqueCwds(tabs: Tab[]): string[] {
  const set = new Set<string>();
  const walk = (n: PaneNode) => {
    if (isLeaf(n)) {
      if (n.cwd) set.add(n.cwd);
      return;
    }
    for (const c of n.children) walk(c);
  };
  for (const t of tabs) if (t.kind === "terminal") walk(t.paneTree);
  return [...set];
}

export async function applySpacesSnapshot(
  snapshot: SpacesSnapshot,
  opts: {
    currentTabs: Tab[];
    launchCwd: string | null;
    home: string | null;
    allocId: () => number;
    replaceTabs: (tabs: Tab[], activeId: number) => void;
    setActiveSpaceForNewTabs: (id: string) => void;
    adoptWorkspaceEnv: (env: WorkspaceEnv) => Promise<string | null>;
  },
): Promise<void> {
  const { spaces, states } = snapshot;
  const prevSpaces = useSpaces.getState().spaces;
  const nextIds = new Set(spaces.map((s) => s.id));

  await saveSpacesList(spaces);
  await Promise.all([
    ...prevSpaces
      .filter((s) => !nextIds.has(s.id))
      .map((s) => deleteSpaceData(s.id)),
    ...spaces.map((s) =>
      saveState(s.id, states[s.id] ?? { tabs: [], activeTabIndex: 0 }),
    ),
  ]);

  const currentActive = useSpaces.getState().activeId;
  const active =
    currentActive && nextIds.has(currentActive) ? currentActive : spaces[0].id;
  await saveActiveId(active);
  opts.setActiveSpaceForNewTabs(active);

  const env = activeSpaceEnv(spaces, active);
  const restoredHome = await opts.adoptWorkspaceEnv(env);

  const restored: Tab[] = [];
  for (const sp of spaces) {
    const st = states[sp.id];
    if (!st) continue;
    restored.push(...hydrateTabs(st.tabs, sp.id, opts.allocId));
  }
  if (!restored.some((t) => t.spaceId === active)) {
    const cwd = freshTabCwd(env, restoredHome, opts.launchCwd, opts.home);
    restored.push(freshTerminalTab(active, cwd, opts.allocId));
  }

  await Promise.allSettled(
    uniqueCwds(restored).map((cwd) => native.workspaceAuthorize(cwd)),
  );

  // Release old terminal views before replacing tabs (rmux detaches, never kills).
  for (const tab of opts.currentTabs) {
    if (tab.kind !== "terminal") continue;
    for (const id of leafIds(tab.paneTree)) disposeSession(id);
  }

  const initialActiveIndex: Record<string, number> = {};
  for (const sp of spaces) {
    initialActiveIndex[sp.id] = states[sp.id]?.activeTabIndex ?? 0;
  }
  useSpaces.getState().hydrate(spaces, active, initialActiveIndex);

  const inActive = restored.filter((t) => t.spaceId === active);
  const idx = states[active]?.activeTabIndex ?? 0;
  const activeTab = inActive[idx] ?? inActive[0] ?? restored[0];
  opts.replaceTabs(restored, activeTab.id);
}
