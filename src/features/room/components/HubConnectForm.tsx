import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Textarea } from "@/components/ui/textarea";
import { setRoomToken } from "@/features/room/lib/credential";
import {
  describeProbeError,
  pairOverHttp,
  roomPairDesktop,
  roomProbe,
  roomSaveTrustedCa,
  setRoomSessionMeta,
  type RoomPairResult,
  type RoomProbeUntrustedCert,
} from "@/features/room/lib/hubApi";
import {
  defaultDeviceName,
  formatSystemCertCommands,
  normalizeHubUrl,
  parsePairString,
} from "@/features/room/lib/pairCode";
import { useRoomStore } from "@/features/room/store/roomStore";
import { useRoomV2Store } from "@/features/room/store/roomV2Store";
import { usePreferencesStore } from "@/features/settings/preferences";
import { setRoomHubUrl } from "@/features/settings/store";
import { cn } from "@/lib/utils";
import { isTauri } from "@tauri-apps/api/core";
import { useEffect, useId, useMemo, useRef, useState } from "react";

type ConnectMode = "pair-code" | "account";

type PendingPairAttempt = {
  url: string;
  username?: string;
  password?: string;
  pairCode?: string;
  deviceName: string;
  expectedCaSha256?: string;
};

type Props = {
  compact?: boolean;
  onConnected?: () => void;
};

function defaultBrowserHubUrl(): string {
  if (
    !isTauri() &&
    typeof window !== "undefined" &&
    window.location?.origin &&
    /^https?:\/\//i.test(window.location.origin)
  ) {
    return window.location.origin;
  }
  return "";
}

export function HubConnectForm({ compact = false, onConnected }: Props) {
  const idPrefix = useId();
  const savedHubUrl = usePreferencesStore((s) => s.roomHubUrl);
  const reconnect = useRoomStore((s) => s.reconnect);
  const initV2 = useRoomV2Store((s) => s.init);
  const resetV2 = useRoomV2Store((s) => s.reset);

  const [mode, setMode] = useState<ConnectMode>(() =>
    isTauri() ? "pair-code" : "account",
  );
  const [hubUrl, setHubUrl] = useState(
    () => savedHubUrl || defaultBrowserHubUrl(),
  );
  const [username, setUsername] = useState("");
  const [password, setPassword] = useState("");
  const [deviceName, setDeviceName] = useState(() => defaultDeviceName());
  const [pairInput, setPairInput] = useState("");

  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [statusMessage, setStatusMessage] = useState<string | null>(null);

  const [untrustedCert, setUntrustedCert] =
    useState<RoomProbeUntrustedCert | null>(null);
  const [pendingAttempt, setPendingAttempt] =
    useState<PendingPairAttempt | null>(null);
  const [importPemOpen, setImportPemOpen] = useState(false);
  const [customPem, setCustomPem] = useState("");
  const [systemCmdOpen, setSystemCmdOpen] = useState(false);
  const pemFileInputRef = useRef<HTMLInputElement>(null);

  useEffect(() => {
    if (savedHubUrl) {
      setHubUrl(savedHubUrl);
    } else {
      const fallback = defaultBrowserHubUrl();
      if (fallback) {
        setHubUrl((prev) => prev || fallback);
      }
    }
  }, [savedHubUrl]);

  const parsedPair = useMemo(
    () => (pairInput.trim() ? parsePairString(pairInput) : null),
    [pairInput],
  );

  const systemCommands = useMemo(() => formatSystemCertCommands(), []);

  const finishPair = async (
    targetUrl: string,
    result: RoomPairResult,
  ): Promise<void> => {
    const normalized = normalizeHubUrl(targetUrl);
    await setRoomHubUrl(normalized);
    await setRoomToken(result.deviceToken);
    setRoomSessionMeta({
      hubUrl: normalized,
      deviceId: result.deviceId,
      user: result.user,
      role: result.role,
      room: result.room,
    });
    setUntrustedCert(null);
    setPendingAttempt(null);
    setPassword("");
    setPairInput("");

    await reconnect();
    resetV2(result.room || "main");
    await initV2(result.room || "main");
    setStatusMessage(`Connected as ${result.user} to #${result.room || "main"}`);
    onConnected?.();
  };

  const executePair = async (
    attempt: PendingPairAttempt,
    trustedCaPem?: string,
  ): Promise<void> => {
    setBusy(true);
    setError(null);
    setStatusMessage(null);
    try {
      const normalized = normalizeHubUrl(attempt.url);
      if (!normalized) {
        setError(
          "Enter a Phantom Hub URL (for example https://100.64.0.13:8099).",
        );
        return;
      }

      if (isTauri()) {
        const probe = await roomProbe(normalized, trustedCaPem);
        if (probe.status === "untrusted_cert") {
          setUntrustedCert(probe);
          setPendingAttempt({ ...attempt, url: normalized });
          return;
        }
        if (probe.status === "unreachable" || probe.status === "http_error") {
          setError(describeProbeError(probe));
          return;
        }
        const pairResult = await roomPairDesktop({
          url: normalized,
          username: attempt.username,
          password: attempt.password,
          pairCode: attempt.pairCode,
          deviceName: attempt.deviceName,
          trustedCaPem,
        });
        await finishPair(normalized, pairResult);
      } else {
        const pairResult = await pairOverHttp({
          url: normalized,
          username: attempt.username,
          password: attempt.password,
          pairCode: attempt.pairCode,
          deviceName: attempt.deviceName,
        });
        await finishPair(normalized, pairResult);
      }
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    } finally {
      setBusy(false);
    }
  };

  const handleSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    if (mode === "account") {
      const targetHubUrl = hubUrl.trim() || defaultBrowserHubUrl();
      if (!targetHubUrl) {
        setError("Enter the Phantom Hub URL.");
        return;
      }
      if (!hubUrl.trim()) {
        setHubUrl(targetHubUrl);
      }
      if (!password) {
        setError("Enter your password.");
        return;
      }
      await executePair({
        url: targetHubUrl,
        username: username.trim() || undefined,
        password,
        deviceName: deviceName.trim() || defaultDeviceName(),
      });
      return;
    }

    const parsed = parsePairString(pairInput);
    if (!parsed.ok) {
      setError(parsed.error);
      return;
    }
    await executePair({
      url: parsed.data.url,
      pairCode: parsed.data.code,
      deviceName: deviceName.trim() || defaultDeviceName(),
      expectedCaSha256: parsed.data.caSha256,
    });
  };

  const trustDetectedCert = async () => {
    if (!untrustedCert || !pendingAttempt) return;
    setBusy(true);
    setError(null);
    try {
      await roomSaveTrustedCa(pendingAttempt.url, untrustedCert.pem);
      await executePair(pendingAttempt, untrustedCert.pem);
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
      setBusy(false);
    }
  };

  const trustCustomPem = async (pemText: string) => {
    if (!pendingAttempt) return;
    const trimmed = pemText.trim();
    if (!trimmed.includes("BEGIN CERTIFICATE")) {
      setError("Imported file does not look like a PEM certificate.");
      return;
    }
    setBusy(true);
    setError(null);
    try {
      await roomSaveTrustedCa(pendingAttempt.url, trimmed);
      setImportPemOpen(false);
      setCustomPem("");
      await executePair(pendingAttempt, trimmed);
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
      setBusy(false);
    }
  };

  const fingerprintMatchesPairCode =
    untrustedCert &&
    pendingAttempt?.expectedCaSha256 &&
    untrustedCert.sha256.replace(/:/g, "").toLowerCase() ===
      pendingAttempt.expectedCaSha256.replace(/:/g, "").toLowerCase();

  const fingerprintMismatch =
    Boolean(untrustedCert && pendingAttempt?.expectedCaSha256) &&
    !fingerprintMatchesPairCode;

  return (
    <div
      className={cn(
        "flex flex-col gap-3 text-left",
        compact ? "text-xs" : "text-sm",
      )}
    >
      <div className="grid grid-cols-2 gap-1 rounded-md border border-border/60 bg-muted/30 p-0.5">
        <button
          type="button"
          onClick={() => {
            setMode("pair-code");
            setError(null);
          }}
          className={cn(
            "rounded px-2 py-1 text-[11px] font-medium transition-colors",
            mode === "pair-code"
              ? "bg-background text-foreground shadow-xs"
              : "text-muted-foreground hover:text-foreground",
          )}
        >
          Pair Code
        </button>
        <button
          type="button"
          onClick={() => {
            setMode("account");
            setError(null);
          }}
          className={cn(
            "rounded px-2 py-1 text-[11px] font-medium transition-colors",
            mode === "account"
              ? "bg-background text-foreground shadow-xs"
              : "text-muted-foreground hover:text-foreground",
          )}
        >
          Account Login
        </button>
      </div>

      <form onSubmit={(e) => void handleSubmit(e)} className="flex flex-col gap-2.5">
        {mode === "pair-code" ? (
          <div className="flex flex-col gap-1.5">
            <label
              htmlFor={`${idPrefix}-pair-code`}
              className="text-[11px] text-muted-foreground"
            >
              Device pairing string
            </label>
            <Textarea
              id={`${idPrefix}-pair-code`}
              value={pairInput}
              onChange={(e) => setPairInput(e.target.value)}
              placeholder="phantom-pair://..."
              rows={2}
              spellCheck={false}
              className="min-h-14 resize-none font-mono text-[11px]"
            />
            {parsedPair?.ok && (
              <div className="rounded border border-emerald-500/30 bg-emerald-500/10 px-2.5 py-1.5 text-[11px]">
                <div className="truncate font-medium text-foreground">
                  Hub: {parsedPair.data.url}
                </div>
                <div className="text-muted-foreground">
                  Valid pair code
                  {parsedPair.data.caSha256
                    ? ` | CA SHA-256: ${parsedPair.data.caSha256.slice(0, 23)}...`
                    : ""}
                </div>
              </div>
            )}
            {parsedPair && !parsedPair.ok && (
              <p className="text-[11px] text-destructive">{parsedPair.error}</p>
            )}
          </div>
        ) : (
          <>
            <div className="flex flex-col gap-1">
              <label
                htmlFor={`${idPrefix}-hub-url`}
                className="text-[11px] text-muted-foreground"
              >
                Hub URL
              </label>
              <Input
                id={`${idPrefix}-hub-url`}
                value={hubUrl}
                onChange={(e) => setHubUrl(e.target.value)}
                placeholder="https://100.64.0.13:8099"
                spellCheck={false}
                autoCapitalize="off"
                autoCorrect="off"
                className="h-8 text-xs"
              />
            </div>
            <div className="grid grid-cols-1 gap-2 sm:grid-cols-2">
              <div className="flex flex-col gap-1">
                <label
                  htmlFor={`${idPrefix}-username`}
                  className="text-[11px] text-muted-foreground"
                >
                  Username
                </label>
                <Input
                  id={`${idPrefix}-username`}
                  value={username}
                  onChange={(e) => setUsername(e.target.value)}
                  placeholder="username"
                  spellCheck={false}
                  autoCapitalize="off"
                  autoCorrect="off"
                  className="h-8 text-xs"
                />
              </div>
              <div className="flex flex-col gap-1">
                <label
                  htmlFor={`${idPrefix}-password`}
                  className="text-[11px] text-muted-foreground"
                >
                  Password
                </label>
                <Input
                  id={`${idPrefix}-password`}
                  type="password"
                  value={password}
                  onChange={(e) => setPassword(e.target.value)}
                  placeholder="Account password"
                  className="h-8 text-xs"
                />
              </div>
            </div>
          </>
        )}

        <div className="flex flex-col gap-1">
          <label
            htmlFor={`${idPrefix}-device-name`}
            className="text-[11px] text-muted-foreground"
          >
            Device name
          </label>
          <Input
            id={`${idPrefix}-device-name`}
            value={deviceName}
            onChange={(e) => setDeviceName(e.target.value)}
            placeholder="Mac-Phantom"
            spellCheck={false}
            className="h-8 text-xs"
          />
        </div>

        <Button
          type="submit"
          size="sm"
          disabled={busy}
          className="mt-0.5 w-full text-xs"
        >
          {busy
            ? "Connecting..."
            : mode === "pair-code"
              ? "Pair and connect"
              : "Sign in and connect"}
        </Button>
      </form>

      {untrustedCert && pendingAttempt && (
        <div className="flex flex-col gap-2 rounded-lg border border-amber-500/40 bg-amber-500/10 p-3 text-[11px]">
          <div className="font-medium text-foreground">
            Untrusted Server Certificate
          </div>
          <p className="text-muted-foreground">
            The server at{" "}
            <span className="font-mono text-foreground">
              {pendingAttempt.url}
            </span>{" "}
            presented a self-signed or private CA certificate. Trusting it saves
            the certificate to Phantom's private trust store without modifying
            your system keychain.
          </p>
          <div className="flex flex-col gap-1 rounded border border-border/60 bg-background/80 p-2 font-mono text-[10.5px]">
            <div>
              <span className="text-muted-foreground">Subject: </span>
              <span className="break-all">{untrustedCert.subject}</span>
            </div>
            <div>
              <span className="text-muted-foreground">Issuer: </span>
              <span className="break-all">{untrustedCert.issuer}</span>
            </div>
            <div>
              <span className="text-muted-foreground">SHA-256: </span>
              <span className="break-all">{untrustedCert.sha256}</span>
            </div>
          </div>

          {fingerprintMatchesPairCode && (
            <p className="text-emerald-500">
              Fingerprint matches the pair code from your Hub.
            </p>
          )}
          {fingerprintMismatch && (
            <p className="font-medium text-destructive">
              Warning: certificate fingerprint does not match the pair code's CA
              fingerprint. Verify before trusting.
            </p>
          )}

          <div className="flex flex-wrap items-center gap-1.5">
            <Button
              type="button"
              size="sm"
              disabled={busy}
              onClick={() => void trustDetectedCert()}
              className="h-7 text-[11px]"
            >
              Trust certificate and connect
            </Button>
            <Button
              type="button"
              size="sm"
              variant="outline"
              disabled={busy}
              onClick={() => setImportPemOpen((v) => !v)}
              className="h-7 text-[11px]"
            >
              Import ca.pem
            </Button>
            <Button
              type="button"
              size="sm"
              variant="ghost"
              disabled={busy}
              onClick={() => {
                setUntrustedCert(null);
                setPendingAttempt(null);
              }}
              className="h-7 text-[11px]"
            >
              Cancel
            </Button>
          </div>

          {importPemOpen && (
            <div className="flex flex-col gap-1.5 rounded border border-border/60 bg-background/70 p-2">
              <div className="flex items-center justify-between gap-2">
                <span className="text-[11px] text-muted-foreground">
                  Choose a .pem/.crt file or paste PEM contents
                </span>
                <Button
                  type="button"
                  size="sm"
                  variant="outline"
                  className="h-6 text-[10.5px]"
                  onClick={() => pemFileInputRef.current?.click()}
                >
                  Choose file
                </Button>
                <input
                  ref={pemFileInputRef}
                  type="file"
                  hidden
                  accept=".pem,.crt,.cer,application/x-pem-file,text/plain"
                  onChange={(ev) => {
                    const file = ev.target.files?.[0];
                    if (file) {
                      void file.text().then((txt) => setCustomPem(txt));
                    }
                    ev.target.value = "";
                  }}
                />
              </div>
              <Textarea
                value={customPem}
                onChange={(e) => setCustomPem(e.target.value)}
                rows={4}
                placeholder="-----BEGIN CERTIFICATE-----"
                className="font-mono text-[10.5px]"
              />
              <div className="flex justify-end">
                <Button
                  type="button"
                  size="sm"
                  disabled={!customPem.trim() || busy}
                  onClick={() => void trustCustomPem(customPem)}
                  className="h-7 text-[11px]"
                >
                  Save CA and connect
                </Button>
              </div>
            </div>
          )}

          <div className="border-t border-border/50 pt-1.5">
            <button
              type="button"
              onClick={() => setSystemCmdOpen((v) => !v)}
              className="text-[11px] text-muted-foreground underline decoration-dotted underline-offset-2 hover:text-foreground"
            >
              {systemCmdOpen ? "Hide" : "Optional:"} system keychain import
              commands (for browsers)
            </button>
            {systemCmdOpen && (
              <div className="mt-1.5 flex flex-col gap-1.5 font-mono text-[10px] text-muted-foreground">
                <div>
                  <div className="font-sans text-[10.5px] font-medium text-foreground">
                    macOS
                  </div>
                  <code className="block break-all rounded bg-background/80 p-1.5">
                    {systemCommands.macos}
                  </code>
                </div>
                <div>
                  <div className="font-sans text-[10.5px] font-medium text-foreground">
                    Linux
                  </div>
                  <code className="block break-all rounded bg-background/80 p-1.5">
                    {systemCommands.linux}
                  </code>
                </div>
                <div>
                  <div className="font-sans text-[10.5px] font-medium text-foreground">
                    Windows
                  </div>
                  <code className="block break-all rounded bg-background/80 p-1.5">
                    {systemCommands.windows}
                  </code>
                </div>
              </div>
            )}
          </div>
        </div>
      )}

      {error && (
        <p
          role="alert"
          className="rounded border border-destructive/40 bg-destructive/10 px-2.5 py-1.5 text-[11px] text-destructive"
        >
          {error}
        </p>
      )}

      {statusMessage && !error && (
        <p className="text-[11px] text-emerald-500">{statusMessage}</p>
      )}
    </div>
  );
}
