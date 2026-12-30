import { KeyboardIcon, Mic01Icon } from "@hugeicons/core-free-icons";
import { HugeiconsIcon } from "@hugeicons/react";
import { useCallback, useEffect, useRef, useState } from "react";
import { toast } from "sonner";
import {
  decodeHexBytes,
  postVoiceAct,
  postVoiceFeedback,
  type VoiceActResponse,
  type VoiceAction,
  type VoiceSpaceInput,
  type VoiceStatePayload,
  type VoiceTabInput,
} from "./voiceClient";

const MIME_CANDIDATES = [
  "audio/webm;codecs=opus",
  "audio/webm",
  "audio/ogg;codecs=opus",
  "audio/mp4",
];

function pickMime(): string | undefined {
  if (typeof MediaRecorder === "undefined") return undefined;
  for (const m of MIME_CANDIDATES) {
    if (MediaRecorder.isTypeSupported(m)) return m;
  }
  return undefined;
}

export type VoiceContextSnapshot = {
  spaces: VoiceSpaceInput[];
  activeSpaceId: string | null;
  prevSpaceId: string | null;
  tabs: VoiceTabInput[];
  activeTabId: number;
  prevTabId: number | null;
  activeLeafId: number | null;
};

type Props = {
  getSnapshot: () => VoiceContextSnapshot;
  onSwitchSpace: (spaceId: string) => void;
  onSwitchTab: (tabId: number) => void;
  onWriteTerminal: (leafId: number, data: string) => boolean;
  onClearTerminal: () => void;
};

type PttState = "idle" | "recording" | "processing";

function actionSummary(action: VoiceAction): string {
  if (action.type === "switch_space") return `切换 Space → ${action.label || action.slot}`;
  if (action.type === "switch_tab") return `切换 Tab → ${action.name || action.tab_idx}`;
  if (action.type === "term_key") return `终端按键 → ${action.label || action.id}`;
  if (action.type === "term_macro") return `终端命令 → ${action.cmd || action.label}`;
  if (action.preview_cmd) return `命令 → ${action.preview_cmd}`;
  if (action.text) return `输入 → ${action.text}`;
  return action.type;
}

const LOCK_KB_KEY = "phantom:lockSoftKeyboard";
const TERM_INPUT_SEL = 'textarea[aria-label="Terminal input"]';

function applySoftKeyboardLock(locked: boolean): void {
  const nodes = document.querySelectorAll<HTMLTextAreaElement>(TERM_INPUT_SEL);
  nodes.forEach((el) => {
    if (locked) {
      el.inputMode = "none";
      el.setAttribute("inputmode", "none");
      el.setAttribute("virtualkeyboardpolicy", "manual");
    } else {
      el.inputMode = "";
      el.removeAttribute("inputmode");
      el.removeAttribute("virtualkeyboardpolicy");
    }
  });
  if (
    locked &&
    document.activeElement instanceof HTMLTextAreaElement &&
    document.activeElement.matches(TERM_INPUT_SEL)
  ) {
    document.activeElement.blur();
  }
}

export function VoicePttButton({
  getSnapshot,
  onSwitchSpace,
  onSwitchTab,
  onWriteTerminal,
  onClearTerminal,
}: Props) {
  const [state, setState] = useState<PttState>("idle");
  const [kbLocked, setKbLocked] = useState<boolean>(() => {
    try {
      return localStorage.getItem(LOCK_KB_KEY) === "1";
    } catch {
      return false;
    }
  });
  const recRef = useRef<MediaRecorder | null>(null);
  const streamRef = useRef<MediaStream | null>(null);
  const chunksRef = useRef<Blob[]>([]);
  const holdingRef = useRef(false);
  const startedAtRef = useRef(0);
  const maxTimerRef = useRef<number | null>(null);

  const supported =
    typeof navigator !== "undefined" &&
    !!navigator.mediaDevices?.getUserMedia &&
    typeof MediaRecorder !== "undefined";

  const teardownStream = useCallback(() => {
    if (maxTimerRef.current !== null) {
      window.clearTimeout(maxTimerRef.current);
      maxTimerRef.current = null;
    }
    streamRef.current?.getTracks().forEach((t) => t.stop());
    streamRef.current = null;
  }, []);

  const executeAction = useCallback(
    (
      res: VoiceActResponse,
      snap: VoiceContextSnapshot,
      fillOnly: boolean,
    ): (() => void) | null => {
      const { action } = res;
      if (action.type === "switch_space" && action.slot) {
        const target = snap.spaces.find((s) => s.slot === action.slot);
        if (!target) {
          toast.warning(`未找到 Space: ${action.slot}`);
          return null;
        }
        const prev = snap.activeSpaceId;
        onSwitchSpace(target.spaceId);
        return prev && prev !== target.spaceId
          ? () => onSwitchSpace(prev)
          : null;
      }

      if (action.type === "switch_tab" && typeof action.tab_idx === "number") {
        const target = snap.tabs.find((t) => t.idx === action.tab_idx);
        if (!target) {
          toast.warning(`未找到 Tab #${action.tab_idx}`);
          return null;
        }
        const prevTab = snap.activeTabId;
        onSwitchTab(target.tabId);
        return prevTab !== target.tabId ? () => onSwitchTab(prevTab) : null;
      }

      if (action.type === "term_key") {
        if (snap.activeLeafId === null) {
          toast.warning("当前不是终端标签页");
          return null;
        }
        if (action.ui_action === "clear_terminal") {
          onClearTerminal();
          return null;
        }
        if (action.bytes_hex) {
          const decoded = decodeHexBytes(action.bytes_hex);
          if (decoded) onWriteTerminal(snap.activeLeafId, decoded);
        }
        return null;
      }

      if (action.type === "term_macro") {
        if (snap.activeLeafId === null) {
          toast.warning("当前不是终端标签页");
          return null;
        }
        const cmd = action.cmd || "";
        if (!cmd) return null;
        onWriteTerminal(snap.activeLeafId, fillOnly ? cmd : `${cmd}\r`);
        return null;
      }

      // L2 / free bash / dictation: always fill-only, never auto-Enter
      const text = action.preview_cmd || action.cmd || action.text || "";
      if (text) {
        if (snap.activeLeafId === null) {
          toast.warning("当前不是终端标签页");
          return null;
        }
        onWriteTerminal(snap.activeLeafId, text);
      }
      return null;
    },
    [onClearTerminal, onSwitchSpace, onSwitchTab, onWriteTerminal],
  );

  const handleResponse = useCallback(
    (res: VoiceActResponse, snap: VoiceContextSnapshot) => {
      const ms = Math.round(res.timings_ms?.total ?? 0);
      const pct = Math.round((res.prob ?? 0) * 100);
      const head = res.transcript ? `「${res.transcript}」` : "(空语音)";
      const summary = actionSummary(res.action);

      if (res.mode === "execute") {
        const undo = executeAction(res, snap, false);
        toast.success(`${summary}`, {
          description: `${head} · ${pct}% · ${ms}ms`,
          duration: 3000,
          action: undo
            ? {
                label: "撤销",
                onClick: () => {
                  undo();
                  postVoiceFeedback(res.event_id, "undo");
                },
              }
            : undefined,
        });
        return;
      }

      if (res.mode === "fill_only") {
        executeAction(res, snap, true);
        toast.info(`已填入终端（未回车）`, {
          description: `${head} → ${res.action.preview_cmd || res.action.cmd || res.action.text || summary} · ${ms}ms`,
          duration: 4000,
        });
        return;
      }

      if (res.mode === "confirm") {
        toast(`${summary}`, {
          description: `需确认 (${res.reason}) · ${head} · ${pct}% · ${ms}ms`,
          duration: 6000,
          action: {
            label: "执行",
            onClick: () => {
              executeAction(res, snap, false);
              postVoiceFeedback(res.event_id, "accepted");
            },
          },
          cancel: {
            label: "取消",
            onClick: () => postVoiceFeedback(res.event_id, "rejected"),
          },
        });
        return;
      }

      toast.message(`未执行 (${res.reason})`, {
        description: `${head} · tier=${res.voice_tier} · ${ms}ms`,
        duration: 3000,
      });
    },
    [executeAction],
  );

  const startRecording = useCallback(async () => {
    if (!supported || state !== "idle") return;
    holdingRef.current = true;
    try {
      const stream = await navigator.mediaDevices.getUserMedia({ audio: true });
      if (!holdingRef.current) {
        stream.getTracks().forEach((t) => t.stop());
        return;
      }
      streamRef.current = stream;
      const mimeType = pickMime();
      const rec = new MediaRecorder(stream, mimeType ? { mimeType } : undefined);
      chunksRef.current = [];
      rec.ondataavailable = (e) => {
        if (e.data.size > 0) chunksRef.current.push(e.data);
      };
      rec.onstop = async () => {
        const durationMs = Date.now() - startedAtRef.current;
        const blob = new Blob(chunksRef.current, {
          type: rec.mimeType || "audio/webm",
        });
        chunksRef.current = [];
        teardownStream();

        if (blob.size === 0 || durationMs < 250) {
          setState("idle");
          return;
        }

        setState("processing");
        const snap = getSnapshot();
        const isTouch =
          typeof window !== "undefined" &&
          ("ontouchstart" in window || (navigator.maxTouchPoints ?? 0) > 0);
        const activeSlot =
          snap.spaces.find((s) => s.spaceId === snap.activeSpaceId)?.slot ?? "S0";
        const prevSlot =
          snap.spaces.find((s) => s.spaceId === snap.prevSpaceId)?.slot ??
          activeSlot;
        const activeTabIdx =
          snap.tabs.find((t) => t.tabId === snap.activeTabId)?.idx ?? 0;
        const prevTabIdx =
          snap.prevTabId !== null
            ? snap.tabs.find((t) => t.tabId === snap.prevTabId)?.idx
            : undefined;

        const payload: VoiceStatePayload = {
          active_space: activeSlot,
          prev_space: prevSlot,
          spaces: snap.spaces.map((s) => ({
            slot: s.slot,
            label: s.label,
            aliases: s.aliases ?? [],
          })),
          tabs: snap.tabs.map((t) => ({
            idx: t.idx,
            kind: t.kind,
            name: t.name,
            busy: t.busy,
          })),
          active_tab: activeTabIdx,
          prev_tab: prevTabIdx,
          device: isTouch ? "mobile" : "desktop",
        };

        try {
          const res = await postVoiceAct(blob, payload);
          handleResponse(res, snap);
        } catch (e) {
          toast.error("语音侧车调用失败", {
            description: e instanceof Error ? e.message : String(e),
          });
        } finally {
          setState("idle");
        }
      };

      recRef.current = rec;
      startedAtRef.current = Date.now();
      rec.start();
      setState("recording");
      // Guard against missed pointerup on mobile/desktop mode (cap at 10s)
      maxTimerRef.current = window.setTimeout(() => {
        holdingRef.current = false;
        if (recRef.current && recRef.current.state !== "inactive") {
          recRef.current.stop();
        }
      }, 10000);
    } catch (e) {
      holdingRef.current = false;
      teardownStream();
      setState("idle");
      toast.error("无法访问麦克风", {
        description: e instanceof Error ? e.message : String(e),
      });
    }
  }, [getSnapshot, handleResponse, state, supported, teardownStream]);

  const stopRecording = useCallback(() => {
    holdingRef.current = false;
    const rec = recRef.current;
    if (rec && rec.state !== "inactive") {
      rec.stop();
    }
  }, []);

  useEffect(() => {
    try {
      localStorage.setItem(LOCK_KB_KEY, kbLocked ? "1" : "0");
    } catch {}
    applySoftKeyboardLock(kbLocked);
    if (!kbLocked) return;

    const onFocusIn = (e: FocusEvent) => {
      const target = e.target;
      if (
        target instanceof HTMLTextAreaElement &&
        target.matches(TERM_INPUT_SEL)
      ) {
        target.inputMode = "none";
        target.setAttribute("inputmode", "none");
        target.setAttribute("virtualkeyboardpolicy", "manual");
      }
    };
    const mo = new MutationObserver(() => applySoftKeyboardLock(true));
    document.addEventListener("focusin", onFocusIn, true);
    mo.observe(document.body, { childList: true, subtree: true });
    return () => {
      document.removeEventListener("focusin", onFocusIn, true);
      mo.disconnect();
    };
  }, [kbLocked]);

  useEffect(() => {
    return () => {
      holdingRef.current = false;
      if (recRef.current && recRef.current.state !== "inactive") {
        recRef.current.stop();
      }
      teardownStream();
    };
  }, [teardownStream]);

  if (!supported) return null;

  return (
    <div className="flex shrink-0 items-center gap-1">
      <button
        type="button"
        onClick={() => {
          const next = !kbLocked;
          setKbLocked(next);
          toast.message(
            next ? "已锁定：禁止终端弹出软键盘" : "已解锁：允许终端弹出软键盘",
            { duration: 1800 },
          );
        }}
        aria-pressed={kbLocked}
        aria-label={kbLocked ? "已禁软键盘（点击解锁）" : "禁止弹出软键盘"}
        title={
          kbLocked
            ? "已禁止终端自动弹出软键盘（点击恢复）"
            : "禁止点击终端时弹出手机软键盘（适合触控板模式）"
        }
        className={`flex h-7 shrink-0 items-center gap-1 rounded-md px-2 text-xs font-medium transition-colors select-none ${
          kbLocked
            ? "bg-amber-500/20 text-amber-500 ring-1 ring-amber-500/40"
            : "text-muted-foreground hover:bg-accent hover:text-foreground"
        }`}
      >
        <HugeiconsIcon icon={KeyboardIcon} size={14} strokeWidth={1.75} />
        <span>{kbLocked ? "已禁键盘" : "禁键盘"}</span>
      </button>

      <button
        type="button"
        onPointerDown={(e) => {
          e.preventDefault();
          e.currentTarget.setPointerCapture(e.pointerId);
          void startRecording();
        }}
        onPointerUp={(e) => {
          e.preventDefault();
          stopRecording();
        }}
        onPointerCancel={() => stopRecording()}
        onContextMenu={(e) => e.preventDefault()}
        disabled={state === "processing"}
        aria-label="按住说话 (PTT)"
        title="按住说话，松开执行"
        className={`flex h-7 shrink-0 touch-none items-center gap-1 rounded-md px-2 text-xs font-medium transition-colors select-none ${
          state === "recording"
            ? "animate-pulse bg-red-500/20 text-red-500 ring-1 ring-red-500/50"
            : state === "processing"
              ? "bg-amber-500/15 text-amber-500"
              : "text-muted-foreground hover:bg-accent hover:text-foreground"
        }`}
      >
        <HugeiconsIcon icon={Mic01Icon} size={14} strokeWidth={1.75} />
        <span>
          {state === "recording"
            ? "松开发送"
            : state === "processing"
              ? "识别中…"
              : "按住说话"}
        </span>
      </button>
    </div>
  );
}
