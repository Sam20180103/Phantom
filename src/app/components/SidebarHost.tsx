import { FileExplorer, type FileExplorerHandle } from "@/features/explorer";
import { SourceControlPanel } from "@/features/git";
import { AgentsPanel } from "@/features/orchestration";
import { RoomPanel } from "@/features/room";
import { SidebarRail, type SidebarViewId } from "@/shell/sidebar";
import type { ComponentProps, RefObject } from "react";

type SourceControlPanelProps = ComponentProps<typeof SourceControlPanel>;
type FileExplorerProps = ComponentProps<typeof FileExplorer>;

type Props = {
  sidebarView: SidebarViewId;
  sidebarCollapsed: boolean;
  explorerRef: RefObject<FileExplorerHandle | null>;
  explorerRoot: string | null;
  explorerGitDecorations: boolean;
  explorerActiveFilePath: string | null;
  activeSpaceRoot: string | null;
  sourceControl: SourceControlPanelProps["sourceControl"];
  pathDropTarget: FileExplorerProps["pathDropTarget"];
  onSelectView: (view: SidebarViewId) => void;
  onOpenFile: (path: string, pin?: boolean) => void;
  onPreviewHtml?: (path: string) => void;
  onPathRenamed: (from: string, to: string) => void;
  onPathDeleted: (path: string) => void;
  onRevealInTerminal: (path: string) => void;
  onAttachToAgent: (path: string) => void;
  onAttachSession: (name: string) => void;
  onOpenGitDiff: SourceControlPanelProps["onOpenDiff"];
  onOpenGitGraph: SourceControlPanelProps["onOpenGitGraph"];
};

export function SidebarHost({
  sidebarView,
  sidebarCollapsed,
  explorerRef,
  explorerRoot,
  explorerGitDecorations,
  explorerActiveFilePath,
  activeSpaceRoot,
  sourceControl,
  pathDropTarget,
  onSelectView,
  onOpenFile,
  onPreviewHtml,
  onPathRenamed,
  onPathDeleted,
  onRevealInTerminal,
  onAttachToAgent,
  onAttachSession,
  onOpenGitDiff,
  onOpenGitGraph,
}: Props) {
  return (
    <div className="flex h-full min-h-0 flex-col border-r border-border/60 bg-card">
      <div
        key={sidebarView}
        className="min-h-0 flex-1 overflow-hidden terax-panel-in"
      >
        {sidebarView === "explorer" ? (
          <FileExplorer
            ref={explorerRef}
            visible={!sidebarCollapsed}
            rootPath={explorerRoot}
            gitStatus={explorerGitDecorations ? sourceControl.status : null}
            activeFilePath={explorerActiveFilePath}
            onOpenFile={onOpenFile}
            onPreviewHtml={onPreviewHtml}
            onPathRenamed={onPathRenamed}
            onPathDeleted={onPathDeleted}
            onRevealInTerminal={onRevealInTerminal}
            onAttachToAgent={onAttachToAgent}
            pathDropTarget={pathDropTarget}
          />
        ) : sidebarView === "agents" ? (
          <AgentsPanel
            cwd={activeSpaceRoot ?? explorerRoot ?? undefined}
            onAttachSession={onAttachSession}
          />
        ) : sidebarView === "room" ? (
          <RoomPanel cwd={activeSpaceRoot ?? explorerRoot ?? undefined} />
        ) : (
          <SourceControlPanel
            open
            sourceControl={sourceControl}
            onOpenDiff={onOpenGitDiff}
            onOpenGitGraph={onOpenGitGraph}
            onOpenFile={onOpenFile}
            onNavigateToPath={onRevealInTerminal}
          />
        )}
      </div>
      <SidebarRail
        activeView={sidebarView}
        onSelectView={onSelectView}
        changedCount={sourceControl.changedCount}
      />
    </div>
  );
}
