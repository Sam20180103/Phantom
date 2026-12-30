import { cn } from "@/lib/utils";
import { revealInFinder } from "@/features/explorer/lib/contextActions";
import { downloadFile } from "@/features/explorer/lib/fileTransfer";
import { fileIconUrl } from "@/features/explorer/lib/iconResolver";
import { currentWorkspaceEnv } from "@/features/workspace";
import {
  Download04Icon,
  File02Icon,
  FolderOpenIcon,
} from "@hugeicons/core-free-icons";
import { HugeiconsIcon } from "@hugeicons/react";
import { invoke, isTauri } from "@tauri-apps/api/core";
import { memo, useCallback, useEffect, useRef, useState } from "react";
import {
  classifyOfficePath,
  formatOfficeFileSize,
  formatOfficeModifiedTime,
  type OfficeKind,
  officeFileName,
} from "./lib/officeFile";

type FileStat = {
  size: number;
  mtime: number;
  kind: string;
};

type StatState =
  | { status: "loading" }
  | { status: "ready"; size: number; mtime: number }
  | { status: "error"; message: string };

const BADGE_TONE: Record<OfficeKind, string> = {
  word: "border-blue-500/25 bg-blue-500/10 text-blue-600 dark:text-blue-400",
  excel:
    "border-emerald-500/25 bg-emerald-500/10 text-emerald-600 dark:text-emerald-400",
  powerpoint:
    "border-orange-500/25 bg-orange-500/10 text-orange-600 dark:text-orange-400",
};

type Props = {
  path: string;
};

export const OfficeFileCard = memo(function OfficeFileCard({ path }: Props) {
  const [stat, setStat] = useState<StatState>({ status: "loading" });
  const requestIdRef = useRef(0);

  const info = classifyOfficePath(path);
  const name = officeFileName(path);
  const iconUrl = fileIconUrl(name);
  const native = isTauri();

  const loadStat = useCallback(() => {
    const requestId = ++requestIdRef.current;
    setStat({ status: "loading" });
    invoke<FileStat>("fs_stat", {
      path,
      workspace: currentWorkspaceEnv(),
    })
      .then((res) => {
        if (requestIdRef.current !== requestId) return;
        setStat({ status: "ready", size: res.size, mtime: res.mtime });
      })
      .catch((err) => {
        if (requestIdRef.current !== requestId) return;
        setStat({ status: "error", message: String(err) });
      });
  }, [path]);

  useEffect(() => {
    loadStat();
    return () => {
      requestIdRef.current += 1;
    };
  }, [loadStat]);

  const handlePrimaryAction = useCallback(() => {
    if (native) {
      void revealInFinder(path);
      return;
    }
    downloadFile(path);
  }, [native, path]);

  return (
    <div className="flex h-full w-full items-center justify-center overflow-auto bg-background p-6">
      <div className="w-full max-w-md rounded-xl border border-border/70 bg-card/60 p-6 shadow-sm">
        <div className="flex items-start gap-3.5">
          <div className="flex size-11 shrink-0 items-center justify-center rounded-lg border border-border/60 bg-muted/40">
            {iconUrl ? (
              <img src={iconUrl} alt="" className="size-6 shrink-0" />
            ) : (
              <HugeiconsIcon
                icon={File02Icon}
                size={22}
                strokeWidth={1.75}
                className="text-muted-foreground"
              />
            )}
          </div>
          <div className="min-w-0 flex-1">
            <div className="flex flex-wrap items-center gap-2">
              {info && (
                <span
                  className={cn(
                    "inline-flex items-center rounded-md border px-1.5 py-0.5 text-[11px] font-medium uppercase tracking-wide",
                    BADGE_TONE[info.kind],
                  )}
                >
                  .{info.extension}
                </span>
              )}
              <span className="text-xs text-muted-foreground">
                {info?.label ?? "Office Document"}
              </span>
            </div>
            <h2
              className="mt-1 break-all text-sm font-medium text-foreground"
              title={name}
            >
              {name}
            </h2>
            <p
              className="mt-0.5 truncate text-[11px] text-muted-foreground/80"
              title={path}
            >
              {path}
            </p>
          </div>
        </div>

        <div className="mt-5 divide-y divide-border/50 rounded-lg border border-border/50 bg-background/60 px-3.5 text-xs">
          <div className="flex items-center justify-between py-2.5">
            <span className="text-muted-foreground">文件大小</span>
            <span className="font-mono text-foreground">
              {stat.status === "loading"
                ? "读取中..."
                : stat.status === "ready"
                  ? formatOfficeFileSize(stat.size)
                  : "--"}
            </span>
          </div>
          <div className="flex items-center justify-between py-2.5">
            <span className="text-muted-foreground">修改时间</span>
            <span className="font-mono text-foreground">
              {stat.status === "loading"
                ? "读取中..."
                : stat.status === "ready"
                  ? formatOfficeModifiedTime(stat.mtime)
                  : "--"}
            </span>
          </div>
        </div>

        {stat.status === "error" && (
          <div className="mt-3 flex items-center justify-between gap-2 rounded-md border border-destructive/30 bg-destructive/10 px-3 py-2 text-xs text-destructive">
            <span className="min-w-0 flex-1 truncate" title={stat.message}>
              无法读取文件信息: {stat.message}
            </span>
            <button
              type="button"
              onClick={loadStat}
              className="shrink-0 underline underline-offset-2 hover:opacity-80"
            >
              重试
            </button>
          </div>
        )}

        <div className="mt-5 flex flex-col gap-2">
          <button
            type="button"
            onClick={handlePrimaryAction}
            className="inline-flex h-9 w-full cursor-pointer items-center justify-center gap-2 rounded-lg bg-primary px-4 text-xs font-medium text-primary-foreground transition-opacity hover:opacity-90 active:opacity-80"
          >
            <HugeiconsIcon
              icon={native ? FolderOpenIcon : Download04Icon}
              size={15}
              strokeWidth={2}
            />
            <span>{native ? "在文件夹中显示" : "下载到本地打开"}</span>
          </button>
          <p className="text-center text-[11px] text-muted-foreground">
            {native
              ? "请在本地使用 WPS 或系统默认办公软件打开编辑"
              : "下载后可直接在本地使用 WPS 等办公软件打开"}
          </p>
        </div>
      </div>
    </div>
  );
});
