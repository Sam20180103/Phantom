import { downloadUrl } from "@/features/explorer/lib/fileTransfer";
import {
  listenFsChanged,
  parentDir,
  watchAdd,
  watchRemove,
} from "@/features/explorer/lib/watch";
import { currentWorkspaceEnv } from "@/features/workspace";
import type { PreviewTab } from "@/shell/tabs";
import { getCurrentWebviewWindow } from "@tauri-apps/api/webviewWindow";
import { useEffect, useRef, useState } from "react";
import { renderHtml } from "./html";

type Props = { file: NonNullable<PreviewTab["file"]>; nonce: number };

export function HtmlPreview({ file, nonce }: Props) {
  const [history, setHistory] = useState([file.path]);
  const path = history[history.length - 1];
  const [revision, setRevision] = useState(0);
  const [page, setPage] = useState<Awaited<ReturnType<typeof renderHtml>>>();
  const [error, setError] = useState("");
  const frame = useRef<HTMLIFrameElement>(null);

  // biome-ignore lint/correctness/useExhaustiveDependencies: nonce and revision explicitly request a fresh disk read.
  useEffect(() => {
    const controller = new AbortController();
    const { signal } = controller;
    const env = currentWorkspaceEnv();
    const files = new Set<string>();
    let timer: ReturnType<typeof setTimeout>;
    const changed = (paths: string[]) => {
      if (
        signal.aborted ||
        !paths.some((p) => files.has(p.replace(/\\/g, "/")))
      )
        return;
      clearTimeout(timer);
      timer = setTimeout(() => setRevision((n) => n + 1), 100);
    };
    const listeners = [
      listenFsChanged(changed),
      getCurrentWebviewWindow().listen<{ path: string }>(
        "fs:file-written",
        (e) => changed([e.payload.path]),
      ),
    ];
    let dirs: string[] = [];
    const read = async (name: string) => {
      signal.throwIfAborted();
      files.add(name);

      const response = await fetch(
        `${downloadUrl(name)}&preview_root=${encodeURIComponent(file.root)}`,
        {
          signal,
          cache: "no-store",
          redirect: "error",
        },
      );
      if (!response.ok) throw new Error(await response.text());
      return response.blob();
    };
    setError("");
    setPage(undefined);
    renderHtml(file.root, path, read)
      .finally(() => {
        if (signal.aborted) return;
        dirs = [...new Set([...files].map(parentDir))];
        watchAdd(dirs, [...files], env);
      })
      .then(
        (result) => {
          if (!signal.aborted) setPage(result);
        },
        (e) => {
          if (!signal.aborted) setError(String(e));
        },
      );
    return () => {
      controller.abort();
      clearTimeout(timer);
      if (dirs.length) watchRemove(dirs, [...files], env);
      for (const listener of listeners) void listener.then((stop) => stop());
    };
  }, [file.root, path, nonce, revision]);

  useEffect(() => {
    const navigate = (event: MessageEvent) => {
      if (!frame.current || event.source !== frame.current.contentWindow)
        return;
      const index = event.data?.previewLink;
      if (!Number.isInteger(index)) return;
      const target = page?.links[index];
      if (target) setHistory((items) => [...items, target]);
    };
    window.addEventListener("message", navigate);
    return () => window.removeEventListener("message", navigate);
  }, [page]);

  return (
    <div className="flex h-full flex-col overflow-hidden rounded-md border border-border/60 bg-background">
      <div className="flex items-center gap-3 border-b border-border/60 px-3 py-2 text-xs">
        <button
          type="button"
          disabled={history.length === 1}
          className="disabled:opacity-40 hover:underline"
          onClick={() => setHistory((items) => items.slice(0, -1))}
        >
          Back
        </button>
        <span className="flex-1 truncate text-muted-foreground" title={path}>
          {path}
        </span>
        <button
          type="button"
          className="hover:underline"
          onClick={() => setRevision((n) => n + 1)}
        >
          Reload
        </button>
      </div>
      {page ? (
        <iframe
          ref={frame}
          sandbox="allow-scripts"
          referrerPolicy="no-referrer"
          srcDoc={page.src}
          title="HTML preview"
          className="min-h-0 w-full flex-1 border-0 bg-white"
        />
      ) : (
        <p className="p-4 text-sm text-muted-foreground">
          {error || "Loading preview…"}
        </p>
      )}
    </div>
  );
}
