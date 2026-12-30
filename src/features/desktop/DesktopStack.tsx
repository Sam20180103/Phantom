import { cn } from "@/lib/utils";
import type { DesktopTab, Tab } from "@/shell/tabs";
import { DesktopPane } from "./DesktopPane";

type Props = {
  tabs: Tab[];
  activeId: number;
};

export function DesktopStack({ tabs, activeId }: Props) {
  const desktops = tabs.filter(
    (t): t is DesktopTab => t.kind === "desktop" && !t.cold,
  );
  if (desktops.length === 0) return null;
  return (
    <div className="relative h-full w-full">
      {desktops.map((t) => {
        const visible = t.id === activeId;
        return (
          <div
            key={t.id}
            className={cn(
              "absolute inset-0",
              !visible && "invisible pointer-events-none",
            )}
            aria-hidden={!visible}
          >
            <DesktopPane visible={visible} />
          </div>
        );
      })}
    </div>
  );
}
