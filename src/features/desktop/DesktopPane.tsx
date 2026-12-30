import { cn } from "@/lib/utils";
import {
  ComputerIcon,
  Copy01Icon,
  KeyboardIcon,
} from "@hugeicons/core-free-icons";
import { HugeiconsIcon } from "@hugeicons/react";
import type RFB from "@novnc/novnc";
import type {
  RFBClipboardDetail,
  RFBCredentialsDetail,
  RFBDesktopNameDetail,
  RFBDisconnectDetail,
  RFBSecurityFailureDetail,
} from "@novnc/novnc";
import { memo, useCallback, useEffect, useRef, useState } from "react";
import { toast } from "sonner";
import {
  buildVncWsUrl,
  type DesktopShortcut,
  getPlatformShortcuts,
  getPrimaryModifierLabel,
  getSetupGuide,
  isMacPlatform,
  type VncStatus,
  XK_SUPER_L,
} from "./lib/vncConfig";

type ConnectionPhase =
  | "probing"
  | "disabled"
  | "unreachable"
  | "connecting"
  | "connected"
  | "disconnected"
  | "error";

type CredentialPrompt = {
  types: string[];
};

type Props = {
  visible: boolean;
};

export const DesktopPane = memo(function DesktopPane({ visible }: Props) {
  const [phase, setPhase] = useState<ConnectionPhase>("probing");
  const [status, setStatus] = useState<VncStatus | null>(null);
  const [desktopName, setDesktopName] = useState<string>("");
  const [errorMessage, setErrorMessage] = useState<string>("");
  const [credentials, setCredentials] = useState<CredentialPrompt | null>(null);
  const [username, setUsername] = useState("");
  const [password, setPassword] = useState("");
  const [scaleViewport, setScaleViewport] = useState(true);
  const [superLocked, setSuperLocked] = useState(false);
  const [mobileInputOpen, setMobileInputOpen] = useState(false);
  const [mobileText, setMobileText] = useState("");

  const containerRef = useRef<HTMLDivElement>(null);
  const rfbRef = useRef<RFB | null>(null);
  const sessionSeqRef = useRef(0);
  const superLockedRef = useRef(false);
  const scaleViewportRef = useRef(scaleViewport);
  scaleViewportRef.current = scaleViewport;

  const disconnectRfb = useCallback(() => {
    sessionSeqRef.current += 1;
    const current = rfbRef.current;
    rfbRef.current = null;
    if (superLockedRef.current && current) {
      try {
        current.sendKey(XK_SUPER_L, "MetaLeft", false);
      } catch {
        // Ignore teardown key-release errors.
      }
    }
    superLockedRef.current = false;
    setSuperLocked(false);
    setCredentials(null);
    if (current) {
      try {
        current.disconnect();
      } catch {
        // noVNC can throw if already disconnected mid-handshake.
      }
    }
  }, []);

  const connectVnc = useCallback(
    async (hostStatus: VncStatus | null) => {
      disconnectRfb();
      const seq = sessionSeqRef.current;
      setPhase("connecting");
      setErrorMessage("");

      try {
        const { default: RFBClient } = await import("@novnc/novnc");
        if (sessionSeqRef.current !== seq) return;
        const targetEl = containerRef.current;
        if (!targetEl) return;
        targetEl.innerHTML = "";

        const url = buildVncWsUrl(window.location);
        const rfb = new RFBClient(targetEl, url, {
          wsProtocols: ["binary"],
        });
        rfbRef.current = rfb;

        rfb.scaleViewport = scaleViewportRef.current;
        // macOS Screen Sharing rejects ExtendedDesktopSize; keep client scaling.
        rfb.resizeSession = !isMacPlatform(hostStatus?.platform ?? "");
        rfb.showDotCursor = true;
        rfb.background = "transparent";

        rfb.addEventListener("connect", () => {
          if (sessionSeqRef.current !== seq) return;
          setCredentials(null);
          setPhase("connected");
          rfb.focus();
        });

        rfb.addEventListener("disconnect", (event) => {
          if (sessionSeqRef.current !== seq) return;
          const detail = (event as CustomEvent<RFBDisconnectDetail>).detail;
          rfbRef.current = null;
          superLockedRef.current = false;
          setSuperLocked(false);
          setCredentials(null);
          if (detail.clean) {
            setPhase("disconnected");
          } else {
            setPhase("error");
            setErrorMessage(
              "连接意外中断。请确认本机 VNC 服务仍在运行，或检查密码是否正确。",
            );
          }
        });

        rfb.addEventListener("credentialsrequired", (event) => {
          if (sessionSeqRef.current !== seq) return;
          const detail = (event as CustomEvent<RFBCredentialsDetail>).detail;
          setCredentials({ types: detail.types });
        });

        rfb.addEventListener("securityfailure", (event) => {
          if (sessionSeqRef.current !== seq) return;
          const detail = (event as CustomEvent<RFBSecurityFailureDetail>)
            .detail;
          setCredentials(null);
          setPhase("error");
          setErrorMessage(
            detail.reason
              ? `认证失败: ${detail.reason}`
              : "认证失败，请检查 VNC 密码设置。",
          );
        });

        rfb.addEventListener("desktopname", (event) => {
          if (sessionSeqRef.current !== seq) return;
          const detail = (event as CustomEvent<RFBDesktopNameDetail>).detail;
          setDesktopName(detail.name ?? "");
        });

        rfb.addEventListener("clipboard", (event) => {
          if (sessionSeqRef.current !== seq) return;
          const detail = (event as CustomEvent<RFBClipboardDetail>).detail;
          if (detail.text && navigator.clipboard?.writeText) {
            void navigator.clipboard.writeText(detail.text).catch(() => {});
          }
        });
      } catch (err) {
        if (sessionSeqRef.current !== seq) return;
        setPhase("error");
        setErrorMessage(`无法初始化 VNC 客户端: ${String(err)}`);
      }
    },
    [disconnectRfb],
  );

  const probeAndConnect = useCallback(async () => {
    disconnectRfb();
    const seq = sessionSeqRef.current;
    setPhase("probing");
    setErrorMessage("");
    try {
      const resp = await fetch("/vnc/status", { credentials: "same-origin" });
      if (!resp.ok) {
        throw new Error(`HTTP ${resp.status}`);
      }
      const data = (await resp.json()) as VncStatus;
      if (sessionSeqRef.current !== seq) return;
      setStatus(data);
      if (!data.enabled) {
        setPhase("disabled");
        return;
      }
      if (!data.reachable) {
        setPhase("unreachable");
        return;
      }
      await connectVnc(data);
    } catch (err) {
      if (sessionSeqRef.current !== seq) return;
      setPhase("error");
      setErrorMessage(`无法检测远程桌面状态: ${String(err)}`);
    }
  }, [connectVnc, disconnectRfb]);

  useEffect(() => {
    void probeAndConnect();
    return () => {
      disconnectRfb();
    };
  }, [probeAndConnect, disconnectRfb]);

  useEffect(() => {
    if (rfbRef.current) {
      rfbRef.current.scaleViewport = scaleViewport;
    }
  }, [scaleViewport]);

  // Release a latched Super/Cmd key when switching away from the desktop tab.
  useEffect(() => {
    if (!visible && superLockedRef.current && rfbRef.current) {
      rfbRef.current.sendKey(XK_SUPER_L, "MetaLeft", false);
      superLockedRef.current = false;
      setSuperLocked(false);
    }
  }, [visible]);

  const sendShortcut = useCallback((shortcut: DesktopShortcut) => {
    const rfb = rfbRef.current;
    if (!rfb) return;
    for (const key of shortcut.keys) {
      rfb.sendKey(key, null, true);
    }
    for (let i = shortcut.keys.length - 1; i >= 0; i -= 1) {
      rfb.sendKey(shortcut.keys[i], null, false);
    }
    rfb.focus();
  }, []);

  const toggleSuperLock = useCallback(() => {
    const rfb = rfbRef.current;
    if (!rfb) return;
    const next = !superLockedRef.current;
    rfb.sendKey(XK_SUPER_L, "MetaLeft", next);
    superLockedRef.current = next;
    setSuperLocked(next);
    rfb.focus();
  }, []);

  const syncClipboardToRemote = useCallback(async () => {
    const rfb = rfbRef.current;
    if (!rfb) return;
    try {
      const text = await navigator.clipboard.readText();
      if (!text) {
        toast.info("本地剪贴板为空");
        return;
      }
      rfb.clipboardPasteFrom(text);
      toast.success("已同步剪贴板到远程桌面");
    } catch {
      toast.error("无法读取浏览器剪贴板，请检查权限");
    }
  }, []);

  const sendMobileText = useCallback(() => {
    const rfb = rfbRef.current;
    if (!rfb || !mobileText) return;
    rfb.clipboardPasteFrom(mobileText);
    for (const ch of mobileText) {
      const codePoint = ch.codePointAt(0);
      if (codePoint !== undefined && codePoint >= 0x20 && codePoint <= 0x7e) {
        rfb.sendKey(codePoint, null, true);
        rfb.sendKey(codePoint, null, false);
      }
    }
    setMobileText("");
    rfb.focus();
  }, [mobileText]);

  const submitCredentials = useCallback(
    (e: React.FormEvent) => {
      e.preventDefault();
      const rfb = rfbRef.current;
      if (!rfb || !credentials) return;
      const payload: { username?: string; password?: string } = {};
      if (credentials.types.includes("username")) payload.username = username;
      if (credentials.types.includes("password")) payload.password = password;
      rfb.sendCredentials(payload);
      setPassword("");
      setCredentials(null);
    },
    [credentials, password, username],
  );

  const copyCommand = useCallback((command: string) => {
    void navigator.clipboard
      ?.writeText(command)
      .then(() => toast.success("命令已复制"))
      .catch(() => toast.error("复制失败"));
  }, []);

  const platform = status?.platform ?? "";
  const compositor = status?.compositor ?? null;
  const shortcuts = getPlatformShortcuts(platform, compositor);
  const modifierLabel = getPrimaryModifierLabel(platform, compositor);
  const guide = status ? getSetupGuide(status) : null;
  const connected = phase === "connected";

  return (
    <div className="relative flex h-full w-full flex-col overflow-hidden rounded-md border border-border/60 bg-background">
      <div className="flex shrink-0 items-center gap-1.5 overflow-x-auto border-b border-border/60 bg-muted/25 px-2.5 py-1.5 text-xs">
        <div className="flex shrink-0 items-center gap-1.5 pr-1">
          <span
            className={cn(
              "size-2 rounded-full",
              connected
                ? "bg-emerald-500"
                : phase === "connecting" || phase === "probing"
                  ? "bg-amber-500"
                  : "bg-muted-foreground/50",
            )}
          />
          <span className="max-w-36 truncate font-medium text-foreground">
            {desktopName ||
              (isMacPlatform(platform)
                ? "macOS Desktop"
                : compositor === "hyprland"
                  ? "Omarchy Desktop"
                  : "Remote Desktop")}
          </span>
        </div>

        {connected && (
          <>
            <div className="mx-1 h-3.5 w-px shrink-0 bg-border/70" />
            <button
              type="button"
              onClick={toggleSuperLock}
              className={cn(
                "shrink-0 cursor-pointer rounded border px-2 py-0.5 text-[11px] transition-colors",
                superLocked
                  ? "border-primary bg-primary text-primary-foreground"
                  : "border-border/70 bg-background text-foreground hover:bg-accent",
              )}
              title={`切换锁定 ${modifierLabel} 修饰键`}
            >
              {modifierLabel}
            </button>
            {shortcuts.map((shortcut) => (
              <button
                key={shortcut.id}
                type="button"
                onClick={() => sendShortcut(shortcut)}
                className="shrink-0 cursor-pointer rounded border border-border/70 bg-background px-2 py-0.5 text-[11px] text-foreground transition-colors hover:bg-accent"
              >
                {shortcut.label}
              </button>
            ))}
            <div className="mx-1 h-3.5 w-px shrink-0 bg-border/70" />
            <button
              type="button"
              onClick={() => setScaleViewport((v) => !v)}
              className="shrink-0 cursor-pointer rounded border border-border/70 bg-background px-2 py-0.5 text-[11px] text-foreground transition-colors hover:bg-accent"
            >
              {scaleViewport ? "自适应" : "1:1"}
            </button>
            <button
              type="button"
              onClick={() => void syncClipboardToRemote()}
              className="shrink-0 cursor-pointer rounded border border-border/70 bg-background px-2 py-0.5 text-[11px] text-foreground transition-colors hover:bg-accent"
              title="将本地剪贴板发送到远程桌面"
            >
              同步剪贴板
            </button>
            <button
              type="button"
              onClick={() => setMobileInputOpen((v) => !v)}
              className={cn(
                "inline-flex shrink-0 cursor-pointer items-center gap-1 rounded border px-2 py-0.5 text-[11px] transition-colors",
                mobileInputOpen
                  ? "border-primary bg-primary/15 text-foreground"
                  : "border-border/70 bg-background text-foreground hover:bg-accent",
              )}
              title="呼出文本输入框（便于手机端输入）"
            >
              <HugeiconsIcon icon={KeyboardIcon} size={12} strokeWidth={1.75} />
              <span>输入</span>
            </button>
          </>
        )}

        <div className="ml-auto flex shrink-0 items-center gap-1.5 pl-2">
          {connected ? (
            <button
              type="button"
              onClick={() => {
                disconnectRfb();
                setPhase("disconnected");
              }}
              className="cursor-pointer rounded border border-border/70 bg-background px-2 py-0.5 text-[11px] text-muted-foreground transition-colors hover:bg-accent hover:text-foreground"
            >
              断开
            </button>
          ) : (
            <button
              type="button"
              onClick={() => void probeAndConnect()}
              className="cursor-pointer rounded border border-border/70 bg-background px-2 py-0.5 text-[11px] text-foreground transition-colors hover:bg-accent"
            >
              重新连接
            </button>
          )}
        </div>
      </div>

      {connected && mobileInputOpen && (
        <form
          onSubmit={(e) => {
            e.preventDefault();
            sendMobileText();
          }}
          className="flex shrink-0 items-center gap-2 border-b border-border/60 bg-muted/20 px-2.5 py-1.5"
        >
          <input
            type="text"
            value={mobileText}
            onChange={(e) => setMobileText(e.target.value)}
            placeholder="输入 ASCII 文本发送到远程（中文建议先点同步剪贴板后粘贴）"
            className="h-7 min-w-0 flex-1 rounded-md border border-border/70 bg-background px-2.5 text-xs text-foreground outline-none focus:border-primary"
          />
          <button
            type="submit"
            className="h-7 shrink-0 cursor-pointer rounded-md bg-primary px-3 text-xs font-medium text-primary-foreground hover:opacity-90"
          >
            发送
          </button>
        </form>
      )}

      <div className="relative min-h-0 flex-1 bg-black/90">
        <div
          ref={containerRef}
          className={cn(
            "h-full w-full overflow-auto",
            !connected && phase !== "connecting" && "hidden",
          )}
        />

        {phase === "probing" && (
          <div className="absolute inset-0 flex items-center justify-center bg-background text-xs text-muted-foreground">
            正在检测本机 VNC 服务...
          </div>
        )}

        {phase === "connecting" && !credentials && (
          <div className="absolute inset-0 flex items-center justify-center bg-background/80 text-xs text-muted-foreground backdrop-blur-xs">
            正在连接远程桌面...
          </div>
        )}

        {phase === "disabled" && (
          <div className="absolute inset-0 flex items-center justify-center bg-background p-6">
            <div className="w-full max-w-md rounded-xl border border-border/70 bg-card/60 p-6 text-center shadow-sm">
              <div className="mx-auto flex size-10 items-center justify-center rounded-lg border border-border/60 bg-muted/40">
                <HugeiconsIcon
                  icon={ComputerIcon}
                  size={20}
                  strokeWidth={1.75}
                />
              </div>
              <h2 className="mt-3 text-sm font-medium text-foreground">
                远程桌面代理已关闭
              </h2>
              <p className="mt-1.5 text-xs text-muted-foreground">
                在 phantom-server 配置中设置{" "}
                <code className="rounded bg-muted px-1 py-0.5 font-mono">
                  vnc-target: 127.0.0.1:5900
                </code>{" "}
                后重启服务即可启用。
              </p>
            </div>
          </div>
        )}

        {phase === "unreachable" && guide && (
          <div className="absolute inset-0 flex items-center justify-center overflow-auto bg-background p-6">
            <div className="w-full max-w-lg rounded-xl border border-border/70 bg-card/60 p-6 shadow-sm">
              <div className="flex items-start gap-3">
                <div className="flex size-10 shrink-0 items-center justify-center rounded-lg border border-border/60 bg-muted/40">
                  <HugeiconsIcon
                    icon={ComputerIcon}
                    size={20}
                    strokeWidth={1.75}
                  />
                </div>
                <div className="min-w-0 flex-1">
                  <h2 className="text-sm font-medium text-foreground">
                    {guide.title}
                  </h2>
                  <p className="mt-1 text-xs text-muted-foreground">
                    {guide.summary}
                  </p>
                </div>
              </div>

              <ol className="mt-4 list-decimal space-y-1.5 pl-4 text-xs text-foreground/90">
                {guide.steps.map((step) => (
                  <li key={step}>{step}</li>
                ))}
              </ol>

              {guide.commands.length > 0 && (
                <div className="mt-4 space-y-2">
                  {guide.commands.map((item) => (
                    <div
                      key={item.command}
                      className="rounded-lg border border-border/60 bg-background/80 p-2.5"
                    >
                      <div className="mb-1 flex items-center justify-between text-[11px] text-muted-foreground">
                        <span>{item.label}</span>
                        <button
                          type="button"
                          onClick={() => copyCommand(item.command)}
                          className="inline-flex cursor-pointer items-center gap-1 text-foreground hover:opacity-80"
                        >
                          <HugeiconsIcon
                            icon={Copy01Icon}
                            size={12}
                            strokeWidth={1.75}
                          />
                          <span>复制</span>
                        </button>
                      </div>
                      <code className="block break-all font-mono text-[11px] text-foreground">
                        {item.command}
                      </code>
                    </div>
                  ))}
                </div>
              )}

              <div className="mt-5 flex flex-wrap items-center gap-2">
                <button
                  type="button"
                  onClick={() => void probeAndConnect()}
                  className="inline-flex h-8 cursor-pointer items-center justify-center rounded-lg bg-primary px-4 text-xs font-medium text-primary-foreground hover:opacity-90"
                >
                  重新检测并连接
                </button>
                <button
                  type="button"
                  onClick={() => void connectVnc(status)}
                  className="inline-flex h-8 cursor-pointer items-center justify-center rounded-lg border border-border/70 bg-background px-3 text-xs text-foreground hover:bg-accent"
                >
                  直接尝试连接
                </button>
              </div>
            </div>
          </div>
        )}

        {(phase === "disconnected" || phase === "error") && (
          <div className="absolute inset-0 flex items-center justify-center bg-background p-6">
            <div className="w-full max-w-md rounded-xl border border-border/70 bg-card/60 p-6 text-center shadow-sm">
              <h2 className="text-sm font-medium text-foreground">
                {phase === "error" ? "远程桌面连接失败" : "已断开远程桌面"}
              </h2>
              {errorMessage && (
                <p className="mt-1.5 text-xs text-destructive">
                  {errorMessage}
                </p>
              )}
              <button
                type="button"
                onClick={() => void probeAndConnect()}
                className="mt-4 inline-flex h-8 cursor-pointer items-center justify-center rounded-lg bg-primary px-4 text-xs font-medium text-primary-foreground hover:opacity-90"
              >
                重新连接
              </button>
            </div>
          </div>
        )}

        {credentials && (
          <div className="absolute inset-0 flex items-center justify-center bg-background/85 p-6 backdrop-blur-xs">
            <form
              onSubmit={submitCredentials}
              className="w-full max-w-sm rounded-xl border border-border/70 bg-card p-5 shadow-md"
            >
              <h3 className="text-sm font-medium text-foreground">
                输入 VNC 认证信息
              </h3>
              <p className="mt-1 text-xs text-muted-foreground">
                {isMacPlatform(platform)
                  ? "请输入 macOS 屏幕共享设置的 VNC 密码（或系统账号密码）。"
                  : "远程 VNC 服务需要密码验证，凭据仅用于当前会话。"}
              </p>
              <div className="mt-4 space-y-3">
                {credentials.types.includes("username") && (
                  <div>
                    <label
                      htmlFor="vnc-username"
                      className="mb-1 block text-xs text-muted-foreground"
                    >
                      用户名
                    </label>
                    <input
                      id="vnc-username"
                      type="text"
                      value={username}
                      onChange={(e) => setUsername(e.target.value)}
                      autoComplete="username"
                      className="h-8 w-full rounded-md border border-border bg-background px-2.5 text-xs text-foreground outline-none focus:border-primary"
                    />
                  </div>
                )}
                {credentials.types.includes("password") && (
                  <div>
                    <label
                      htmlFor="vnc-password"
                      className="mb-1 block text-xs text-muted-foreground"
                    >
                      密码
                    </label>
                    <input
                      id="vnc-password"
                      type="password"
                      value={password}
                      onChange={(e) => setPassword(e.target.value)}
                      autoComplete="current-password"
                      className="h-8 w-full rounded-md border border-border bg-background px-2.5 text-xs text-foreground outline-none focus:border-primary"
                    />
                  </div>
                )}
              </div>
              <div className="mt-4 flex justify-end gap-2">
                <button
                  type="button"
                  onClick={() => {
                    disconnectRfb();
                    setPhase("disconnected");
                  }}
                  className="h-8 cursor-pointer rounded-md border border-border px-3 text-xs text-muted-foreground hover:bg-accent hover:text-foreground"
                >
                  取消
                </button>
                <button
                  type="submit"
                  className="h-8 cursor-pointer rounded-md bg-primary px-4 text-xs font-medium text-primary-foreground hover:opacity-90"
                >
                  连接
                </button>
              </div>
            </form>
          </div>
        )}
      </div>
    </div>
  );
});
