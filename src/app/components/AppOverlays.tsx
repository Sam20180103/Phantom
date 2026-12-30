import { Toaster } from "@/components/ui/sonner";
import { AgentNotificationsBridge } from "@/features/agents";
import {
  AgentRunBridge,
  AiMiniWindow,
  LocalAgentNotificationsBridge,
  SelectionAskAi,
} from "@/features/ai";
import { NewEditorDialog } from "@/features/editor";
import { CommandPalette } from "@/shell/command-palette";
import { type Tab, TabSwitcherHud } from "@/shell/tabs";
import type { ComponentProps } from "react";
import { CloseDialogs } from "./CloseDialogs";

type CommandPaletteProps = ComponentProps<typeof CommandPalette>;
type TabSwitcherHudProps = ComponentProps<typeof TabSwitcherHud>;
type AgentRunBridgeProps = ComponentProps<typeof AgentRunBridge>;
type CloseDialogsProps = ComponentProps<typeof CloseDialogs>;

type PresenceState = {
  mounted: boolean;
  state: "open" | "closed";
};

type Props = {
  tabs: Tab[];
  spaceTabs: Tab[];
  activeId: number;
  explorerRoot: string | null;
  home: string | null;
  hasComposer: boolean;
  miniPresence: PresenceState;
  askPresence: PresenceState;
  askPopup: { x: number; y: number } | null;
  onAskFromSelection: () => void;
  onDismissAskPopup: () => void;
  onActivateAgent: (tabId: number, leafId: number) => void;
  openAiDiffTab: AgentRunBridgeProps["openAiDiffTab"];
  closeAiDiffTab: AgentRunBridgeProps["closeAiDiffTab"];
  switcherState: TabSwitcherHudProps["state"] | null;
  commandPaletteOpen: boolean;
  onCommandPaletteOpenChange: (open: boolean) => void;
  paletteInitialMode: CommandPaletteProps["initialMode"];
  commandPaletteItems: CommandPaletteProps["commandItems"];
  onOpenContentHit: CommandPaletteProps["onOpenContentHit"];
  insertHistoryCommand: CommandPaletteProps["insertCommand"];
  newEditorOpen: boolean;
  onNewEditorOpenChange: (open: boolean) => void;
  onOpenCreatedFile: (path: string) => void;
  closeDialogs: Omit<CloseDialogsProps, "tabs">;
};

export function AppOverlays({
  tabs,
  spaceTabs,
  activeId,
  explorerRoot,
  home,
  hasComposer,
  miniPresence,
  askPresence,
  askPopup,
  onAskFromSelection,
  onDismissAskPopup,
  onActivateAgent,
  openAiDiffTab,
  closeAiDiffTab,
  switcherState,
  commandPaletteOpen,
  onCommandPaletteOpenChange,
  paletteInitialMode,
  commandPaletteItems,
  onOpenContentHit,
  insertHistoryCommand,
  newEditorOpen,
  onNewEditorOpenChange,
  onOpenCreatedFile,
  closeDialogs,
}: Props) {
  return (
    <>
      <AgentNotificationsBridge
        tabs={tabs}
        activeId={activeId}
        onActivate={onActivateAgent}
      />
      <Toaster position="bottom-right" />

      {hasComposer ? (
        <>
          <AgentRunBridge
            openAiDiffTab={openAiDiffTab}
            closeAiDiffTab={closeAiDiffTab}
          />
          <LocalAgentNotificationsBridge />
        </>
      ) : null}

      {hasComposer && miniPresence.mounted ? (
        <AiMiniWindow state={miniPresence.state} />
      ) : null}

      {askPresence.mounted ? (
        <SelectionAskAi
          state={askPresence.state}
          x={askPopup?.x ?? 0}
          y={askPopup?.y ?? 0}
          onAsk={onAskFromSelection}
          onDismiss={onDismissAskPopup}
        />
      ) : null}

      {switcherState && (
        <TabSwitcherHud tabs={spaceTabs} state={switcherState} />
      )}

      <CommandPalette
        open={commandPaletteOpen}
        onOpenChange={onCommandPaletteOpenChange}
        initialMode={paletteInitialMode}
        commandItems={commandPaletteItems}
        workspaceRoot={explorerRoot}
        onOpenContentHit={onOpenContentHit}
        insertCommand={insertHistoryCommand}
      />

      <NewEditorDialog
        open={newEditorOpen}
        onOpenChange={onNewEditorOpenChange}
        rootPath={explorerRoot ?? home}
        onCreated={onOpenCreatedFile}
      />

      <CloseDialogs tabs={tabs} {...closeDialogs} />
    </>
  );
}
