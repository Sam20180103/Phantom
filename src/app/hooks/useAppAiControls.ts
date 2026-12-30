import { useAiBootstrap, useChatStore, useSelectionAskAi } from "@/features/ai";
import { openSettingsWindow } from "@/features/settings/openSettingsWindow";
import { usePresence } from "@/lib/usePresence";
import type { Tab } from "@/shell/tabs";
import { useCallback } from "react";

type Params = {
  activeTab: Tab | undefined;
  captureActiveSelection: () => string | null;
};

export function useAppAiControls({
  activeTab,
  captureActiveSelection,
}: Params) {
  const miniOpen = useChatStore((s) => s.mini.open);
  const miniPresence = usePresence(miniOpen, 200);
  const openMini = useChatStore((s) => s.openMini);
  const toggleMini = useChatStore((s) => s.toggleMini);
  const focusInput = useChatStore((s) => s.focusInput);
  const openPanel = useChatStore((s) => s.openPanel);
  const panelOpen = useChatStore((s) => s.panelOpen);
  const setLive = useChatStore((s) => s.setLive);
  const respondToApproval = useChatStore((s) => s.respondToApproval);
  const attachSelection = useChatStore((s) => s.attachSelection);
  const { hasComposer, keysLoaded } = useAiBootstrap();

  const togglePanelAndFocus = useCallback(() => {
    if (!hasComposer) {
      void openSettingsWindow("models");
      return;
    }
    if (panelOpen) {
      useChatStore.getState().closePanel();
    } else {
      openPanel();
      focusInput(null);
    }
  }, [hasComposer, panelOpen, openPanel, focusInput]);

  const handleAttachFileToAgent = useCallback(
    (path: string) => {
      if (!hasComposer) {
        void openSettingsWindow("models");
        return;
      }
      window.dispatchEvent(
        new CustomEvent<string>("terax:ai-attach-file", { detail: path }),
      );
      openPanel();
      focusInput(null);
    },
    [hasComposer, openPanel, focusInput],
  );

  const askFromSelection = useCallback(() => {
    if (!hasComposer) {
      void openSettingsWindow("models");
      return;
    }
    const selection = captureActiveSelection();
    if (!selection?.trim()) {
      focusInput(null);
      return;
    }
    const source: "terminal" | "editor" =
      activeTab?.kind === "editor" ? "editor" : "terminal";
    attachSelection(selection, source);
  }, [
    hasComposer,
    captureActiveSelection,
    focusInput,
    attachSelection,
    activeTab,
  ]);

  const onActivateLocalAgent = useCallback(() => {
    openPanel();
    focusInput(null);
  }, [openPanel, focusInput]);

  const { askPopup, setAskPopup, onAskFromSelection } = useSelectionAskAi({
    captureActiveSelection,
    askFromSelection,
  });
  const askPresence = usePresence(Boolean(askPopup), 120);

  return {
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
  };
}
