declare module "@novnc/novnc" {
  export interface RFBOptions {
    credentials?: {
      username?: string;
      password?: string;
      target?: string;
    };
    repeaterID?: string;
    shared?: boolean;
    wsProtocols?: string[];
  }

  export interface RFBCredentialsDetail {
    types: string[];
  }

  export interface RFBDisconnectDetail {
    clean: boolean;
  }

  export interface RFBSecurityFailureDetail {
    status: number;
    reason?: string;
  }

  export interface RFBClipboardDetail {
    text: string;
  }

  export interface RFBDesktopNameDetail {
    name: string;
  }

  export default class RFB extends EventTarget {
    constructor(target: HTMLElement, url: string, options?: RFBOptions);
    viewOnly: boolean;
    focusOnClick: boolean;
    clipViewport: boolean;
    dragViewport: boolean;
    scaleViewport: boolean;
    resizeSession: boolean;
    showDotCursor: boolean;
    background: string;
    qualityLevel: number;
    compressionLevel: number;
    disconnect(): void;
    sendCredentials(credentials: {
      username?: string;
      password?: string;
      target?: string;
    }): void;
    sendKey(keysym: number, code?: string | null, down?: boolean): void;
    sendCtrlAltDel(): void;
    focus(options?: FocusOptions): void;
    blur(): void;
    clipboardPasteFrom(text: string): void;
  }
}
