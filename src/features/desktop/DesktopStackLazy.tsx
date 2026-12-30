import { type ComponentProps, lazy, Suspense } from "react";
import type { DesktopStack as DesktopStackType } from "./DesktopStack";

const Lazy = lazy(() =>
  import("./DesktopStack").then((m) => ({ default: m.DesktopStack })),
);

export function DesktopStack(props: ComponentProps<typeof DesktopStackType>) {
  if (!props.tabs.some((t) => t.kind === "desktop" && !t.cold)) return null;
  return (
    <Suspense fallback={null}>
      <Lazy {...props} />
    </Suspense>
  );
}
