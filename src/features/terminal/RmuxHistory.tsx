import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogTitle,
} from "@/components/ui/dialog";
import { invoke } from "@tauri-apps/api/core";
import { useEffect, useState } from "react";

export default function RmuxHistory({
  id,
  onClose,
}: {
  id: number;
  onClose: () => void;
}) {
  const [text, setText] = useState("正在读取历史记录…");
  useEffect(() => {
    let active = true;
    void invoke<string>("pty_history", { id }).then(
      (snapshot) => {
        if (active) setText(snapshot || "没有保留的历史记录。");
      },
      () => {
        if (active) setText("无法读取历史记录，请检查 rmux 会话和服务器版本。");
      },
    );
    return () => {
      active = false;
    };
  }, [id]);

  return (
    <Dialog open onOpenChange={(open) => !open && onClose()}>
      <DialogContent className="sm:max-w-[92vw]">
        <DialogTitle>终端历史</DialogTitle>
        <DialogDescription>
          只读快照 · 最近最多 5,000 行历史和当前屏幕 · 按 Esc 返回终端
        </DialogDescription>
        <textarea
          readOnly
          aria-label="终端历史记录"
          className="h-[70dvh] w-full resize-none overscroll-contain rounded-md bg-muted p-3 font-mono text-sm select-text"
          value={text}
        />
      </DialogContent>
    </Dialog>
  );
}
