import "@/styles/globals.css";

import { RoomPanel } from "@/features/room/RoomPanel";
import { ThemeProvider } from "@/shell/theme";
import ReactDOM from "react-dom/client";

ReactDOM.createRoot(document.getElementById("room-root") as HTMLElement).render(
  <ThemeProvider>
    <div className="flex h-dvh w-screen flex-col overflow-hidden bg-background text-foreground">
      <RoomPanel cwd={undefined} standalone />
    </div>
  </ThemeProvider>,
);
