export type VncStatus = {
  enabled: boolean;
  target: string | null;
  reachable: boolean;
  platform: string;
  compositor: string | null;
};

export type SetupGuide = {
  title: string;
  summary: string;
  steps: string[];
  commands: { label: string; command: string }[];
};

export type DesktopShortcut = {
  id: string;
  label: string;
  keys: number[];
};

export const XK_SUPER_L = 0xffeb;
export const XK_CONTROL_L = 0xffe3;
export const XK_ALT_L = 0xffe9;
export const XK_SPACE = 0x0020;
export const XK_TAB = 0xff09;
export const XK_ESCAPE = 0xff1b;
export const XK_RETURN = 0xff0d;
export const XK_W = 0x0077;
export const XK_Q = 0x0071;
export const XK_F = 0x0066;
export const XK_F4 = 0xffc1;

export function buildVncWsUrl(loc: { protocol: string; host: string }): string {
  const scheme = loc.protocol === "https:" ? "wss:" : "ws:";
  return `${scheme}//${loc.host}/ws/vnc`;
}

export function isMacPlatform(platform: string): boolean {
  return platform === "macos" || platform === "darwin";
}

export function isHyprlandCompositor(compositor: string | null): boolean {
  return compositor === "hyprland";
}

export function getPrimaryModifierLabel(
  platform: string,
  compositor: string | null,
): string {
  if (isMacPlatform(platform)) return "Cmd";
  if (isHyprlandCompositor(compositor)) return "Super";
  return "Super";
}

export function getPlatformShortcuts(
  platform: string,
  compositor: string | null,
): DesktopShortcut[] {
  if (isMacPlatform(platform)) {
    return [
      { id: "spotlight", label: "Cmd+Space", keys: [XK_SUPER_L, XK_SPACE] },
      { id: "switch", label: "Cmd+Tab", keys: [XK_SUPER_L, XK_TAB] },
      { id: "close", label: "Cmd+W", keys: [XK_SUPER_L, XK_W] },
      { id: "quit", label: "Cmd+Q", keys: [XK_SUPER_L, XK_Q] },
    ];
  }
  if (isHyprlandCompositor(compositor)) {
    return [
      { id: "launcher", label: "Super+Space", keys: [XK_SUPER_L, XK_SPACE] },
      { id: "close", label: "Super+W", keys: [XK_SUPER_L, XK_W] },
      { id: "fullscreen", label: "Super+F", keys: [XK_SUPER_L, XK_F] },
    ];
  }
  return [
    { id: "switch", label: "Alt+Tab", keys: [XK_ALT_L, XK_TAB] },
    { id: "close", label: "Alt+F4", keys: [XK_ALT_L, XK_F4] },
  ];
}

export function getSetupGuide(status: VncStatus): SetupGuide {
  const target = status.target ?? "127.0.0.1:5900";
  const [host = "127.0.0.1", port = "5900"] = target.split(":");

  if (isMacPlatform(status.platform)) {
    return {
      title: "macOS Screen Sharing 未开启",
      summary: `未检测到本机 VNC 服务 (${target})。macOS 已内置屏幕共享，开启后即可连接。`,
      steps: [
        "打开 系统设置 -> 通用 -> 共享 -> 开启「屏幕共享」",
        "点击「屏幕共享」右侧的 i 图标 -> 点击「电脑设置」",
        "勾选「VNC 观察者可以使用密码控制屏幕」并设置密码",
        "如果 Mac 合盖或无外接显示器，建议配合虚拟显示器工具使用",
      ],
      commands: [],
    };
  }

  if (isHyprlandCompositor(status.compositor)) {
    return {
      title: "Omarchy / Hyprland 未启动 wayvnc",
      summary: `未检测到本机 VNC 服务 (${target})。在 Phantom 终端启动 wayvnc 即可连接。`,
      steps: [
        "仅监听回环地址，流量由 Phantom 的 HTTPS + 登录鉴权保护，无需暴露 5900 端口",
        "如果物理屏分辨率过大或无外接显示器，可先创建 headless 虚拟屏再绑定",
      ],
      commands: [
        { label: "启动 wayvnc", command: `wayvnc ${host} ${port}` },
        {
          label: "可选: 创建虚拟显示器",
          command: `hyprctl output create headless && wayvnc -o HEADLESS-1 ${host} ${port}`,
        },
      ],
    };
  }

  if (status.platform === "windows") {
    return {
      title: "Windows VNC 服务未运行",
      summary: `未检测到本机 VNC 服务 (${target})。`,
      steps: [
        "安装 TightVNC 或 TigerVNC Server，并以系统服务方式运行",
        `在配置中仅允许回环地址监听 (${target})`,
      ],
      commands: [],
    };
  }

  return {
    title: "Linux VNC 服务未运行",
    summary: `未检测到本机 VNC 服务 (${target})。`,
    steps: [
      "Wayland (Hyprland/Sway) 推荐使用 wayvnc，X11 推荐使用 x11vnc 或 TigerVNC",
      "仅绑定 127.0.0.1，由 Phantom 代理加密访问",
    ],
    commands: [
      { label: "Wayland (wayvnc)", command: `wayvnc ${host} ${port}` },
      {
        label: "X11 (x11vnc)",
        command: `x11vnc -localhost -rfbport ${port} -forever`,
      },
    ],
  };
}
