import {
  type FlushResult,
  flushSessionWrites,
} from "@/features/ai/lib/sessions";
import { flushPersist } from "@/features/ai/store/chatStore";
import type { Tab } from "@/shell/tabs";
import { leafHasForegroundProcess, leafIds } from "@/features/terminal";
import { getCurrentWindow } from "@tauri-apps/api/window";
import {
  type RefObject,
  useCallback,
  useEffect,
  useRef,
  useState,
} from "react";
import { toast } from "sonner";

async function anyTerminalBusy(tabs: Tab[]): Promise<boolean> {
  const leaves = tabs.flatMap((t) =>
    t.kind === "terminal" ? leafIds(t.paneTree) : [],
  );
  if (leaves.length === 0) return false;
  const checks = await Promise.all(leaves.map(leafHasForegroundProcess));
  return checks.some(Boolean);
}

/** How long closing waits for chat history to reach the disk. */
export const CLOSE_FLUSH_TIMEOUT_MS = 4_000;

/**
 * Failing to save chat history must never make the window impossible to close.
 * The first failed flush keeps the window open once, with a visible error and a
 * "Close anyway" action; any further close request closes immediately.
 */
export function closeAfterFlush(
  flush: Pick<FlushResult, "ok">,
  alreadyWarned: boolean,
): "close" | "warn" {
  return flush.ok || alreadyWarned ? "close" : "warn";
}

export type AppCloseBlocker = {
  dirtyEditors: number;
  busyTerminal: boolean;
};

export function useAppCloseGuard(tabsRef: RefObject<Tab[]>) {
  const [pendingAppClose, setPendingAppClose] =
    useState<AppCloseBlocker | null>(null);
  const forceClose = useRef(false);
  const closing = useRef(false);
  const warned = useRef(false);
  const closeWindow = useCallback(async () => {
    forceClose.current = true;
    try {
      await getCurrentWindow().close();
    } catch (error) {
      forceClose.current = false;
      toast.error("Could not close the window", {
        description: String(error),
      });
    }
  }, []);
  const finishClose = useCallback(async () => {
    if (closing.current) return;
    closing.current = true;
    try {
      flushPersist();
      const flush = await flushSessionWrites({
        timeoutMs: CLOSE_FLUSH_TIMEOUT_MS,
      });
      if (closeAfterFlush(flush, warned.current) === "warn") {
        warned.current = true;
        toast.error("Could not save chat history", {
          id: "close-save-failed",
          duration: Number.POSITIVE_INFINITY,
          description: flush.timedOut
            ? "Saving is taking too long. The latest messages may be lost."
            : "The latest messages may be lost.",
          action: {
            label: "Close anyway",
            onClick: () => void closeWindow(),
          },
        });
        return;
      }
      await closeWindow();
    } finally {
      closing.current = false;
    }
  }, [closeWindow]);

  useEffect(() => {
    let unlisten: (() => void) | undefined;
    let disposed = false;
    void getCurrentWindow()
      .onCloseRequested(async (event) => {
        if (forceClose.current) return;
        event.preventDefault();
        const busyTerminal = await anyTerminalBusy(tabsRef.current);
        // Count after the await so edits made during the IPC check are seen.
        const dirtyEditors = tabsRef.current.filter(
          (t) => t.kind === "editor" && t.dirty,
        ).length;
        if (dirtyEditors > 0 || busyTerminal) {
          setPendingAppClose({ dirtyEditors, busyTerminal });
        } else {
          void finishClose();
        }
      })
      .then((un) => {
        if (disposed) un();
        else unlisten = un;
      });
    return () => {
      disposed = true;
      unlisten?.();
    };
  }, [tabsRef, finishClose]);

  const confirmAppClose = useCallback(() => {
    setPendingAppClose(null);
    void finishClose();
  }, [finishClose]);

  const cancelAppClose = useCallback(() => setPendingAppClose(null), []);

  return { pendingAppClose, confirmAppClose, cancelAppClose };
}
