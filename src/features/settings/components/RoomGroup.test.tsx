import { RoomGroup } from "@/features/settings/components/RoomGroup";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";

vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn(),
  isTauri: vi.fn(() => false),
}));

describe("RoomGroup collaboration policy settings integration", () => {
  it("renders Collaboration Policy & Batch Confirmation in disabled unauthorized state by default", () => {
    const html = renderToStaticMarkup(<RoomGroup />);

    expect(html).toContain("Room &amp; Hub Connection");
    expect(html).toContain("Collaboration Policy &amp; Batch Confirmation");
    expect(html).toContain("Unauthorized");
    expect(html).toContain('aria-disabled="true"');
    expect(html).not.toContain("Active Grant");
  });
});
