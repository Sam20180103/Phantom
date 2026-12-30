import { describe, expect, it } from "vitest";
import {
  buildVncWsUrl,
  getPlatformShortcuts,
  getSetupGuide,
  XK_SUPER_L,
} from "./vncConfig";

describe("buildVncWsUrl", () => {
  it("uses wss for https and ws for http", () => {
    expect(buildVncWsUrl({ protocol: "https:", host: "dev.example.com" })).toBe(
      "wss://dev.example.com/ws/vnc",
    );
    expect(buildVncWsUrl({ protocol: "http:", host: "127.0.0.1:8099" })).toBe(
      "ws://127.0.0.1:8099/ws/vnc",
    );
  });
});

describe("getPlatformShortcuts", () => {
  it("returns Cmd shortcuts for macOS", () => {
    const shortcuts = getPlatformShortcuts("macos", null);
    expect(shortcuts.map((s) => s.label)).toContain("Cmd+Space");
    expect(shortcuts[0]?.keys[0]).toBe(XK_SUPER_L);
  });

  it("returns Super shortcuts for Hyprland/Omarchy", () => {
    const shortcuts = getPlatformShortcuts("linux", "hyprland");
    expect(shortcuts.map((s) => s.label)).toContain("Super+Space");
    expect(shortcuts.map((s) => s.label)).toContain("Super+W");
  });
});

describe("getSetupGuide", () => {
  it("provides macOS Screen Sharing instructions", () => {
    const guide = getSetupGuide({
      enabled: true,
      target: "127.0.0.1:5900",
      reachable: false,
      platform: "macos",
      compositor: null,
    });
    expect(guide.title).toContain("macOS");
    expect(guide.steps.some((s) => s.includes("VNC"))).toBe(true);
  });

  it("provides Omarchy wayvnc commands with configured target", () => {
    const guide = getSetupGuide({
      enabled: true,
      target: "127.0.0.1:5901",
      reachable: false,
      platform: "linux",
      compositor: "hyprland",
    });
    expect(guide.title).toContain("Omarchy");
    expect(guide.commands[0]?.command).toBe("wayvnc 127.0.0.1 5901");
  });
});
