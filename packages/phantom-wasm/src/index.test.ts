import { describe, expect, it, vi } from "vitest";
import {
  createFallbackKernel,
  createPhantomKernel,
  loadPhantomWasm,
  type PhantomWasmExports,
} from "./index";

function encodeAiFrame(
  reqId: bigint,
  kind: number,
  payload: Uint8Array,
): Uint8Array {
  const out = new Uint8Array(10 + payload.byteLength);
  out[0] = 0x04;
  new DataView(out.buffer).setBigUint64(1, reqId, true);
  out[9] = kind;
  out.set(payload, 10);
  return out;
}

describe("@phantom/wasm fallback kernel", () => {
  const kernel = createFallbackKernel();

  it("decodes AI HTTP stream binary packets and rejects invalid packets", () => {
    const bodyFrame = encodeAiFrame(
      42n,
      1,
      new TextEncoder().encode("data: ok\n\n"),
    );
    const decoded = kernel.decodeAiStreamPacket(bodyFrame);
    expect(decoded.reqId).toBe(42);
    expect(decoded.kind).toBe("body");
    expect(new TextDecoder().decode(decoded.payload)).toBe("data: ok\n\n");

    const endFrame = encodeAiFrame(42n, 2, new Uint8Array());
    expect(kernel.decodeAiStreamPacket(endFrame)).toEqual({
      reqId: 42,
      kind: "end",
      payload: new Uint8Array(),
    });

    expect(() => kernel.decodeAiStreamPacket(new Uint8Array([0x04, 1]))).toThrow();
    expect(() =>
      kernel.decodeAiStreamPacket(encodeAiFrame(1n, 1, new Uint8Array())),
    ).toThrow();
    expect(() =>
      kernel.decodeAiStreamPacket(encodeAiFrame(1n, 9, new Uint8Array())),
    ).toThrow();
  });

  it("parses OSC 7, OSC 52, OSC 133, and OSC 777 markers", () => {
    expect(kernel.parseOsc7Cwd("file:///C:/Users/me/project")).toBe(
      "C:/Users/me/project",
    );
    expect(kernel.parseOsc7Cwd("file:///c/Users/leo/project", true)).toBe(
      "C:/Users/leo/project",
    );
    expect(kernel.parseOsc7Cwd("https://example.com/path")).toBeNull();

    expect(kernel.validateOsc52("c;SGVsbG8=")).toBe("Hello");
    expect(kernel.validateOsc52("c;?")).toBeNull();
    expect(kernel.validateOsc52("p;SGVsbG8=")).toBeNull();

    expect(kernel.parseOsc133("A")).toEqual({ marker: "prompt_start" });
    expect(kernel.parseOsc133("C;codex exec")).toEqual({
      marker: "command_start",
      command: "codex exec",
    });
    expect(kernel.parseOsc133("D;0")).toEqual({
      marker: "command_end",
      exitCode: 0,
    });
    expect(kernel.parseOsc133("D;bad")).toBeNull();

    expect(kernel.parseOsc777Agent("notify;Terax;attention")).toEqual({
      agent: "claude",
      event: "attention",
    });
    expect(kernel.parseOsc777Agent("notify;Terax;codex;finished")).toEqual({
      agent: "codex",
      event: "finished",
    });
    expect(kernel.parseOsc777Agent("notify;Terax;evil;attention")).toBeNull();
  });

  it("normalizes cross-platform paths and enforces secret-path deny-list", () => {
    expect(kernel.normalizePath("\\\\server\\share\\a\\..\\b")).toBe(
      "//server/share/b",
    );
    expect(kernel.normalizePath("C:\\Users\\me\\project\\")).toBe(
      "C:/Users/me/project",
    );

    expect(kernel.isSecretPath("/home/me/.env.local")).toBe(true);
    expect(kernel.isSecretPath("C:\\Users\\me\\.env::$DATA")).toBe(true);
    expect(kernel.isSecretPath("/home/me/project/../.ssh/id_rsa")).toBe(true);
    expect(kernel.isSecretPath("/home/me/src/main.rs")).toBe(false);
    expect(kernel.isWriteBlocked("C:\\Windows\\System32\\cmd.exe")).toBe(true);
    expect(kernel.isWriteBlocked("/home/me/src/main.rs")).toBe(false);
  });

  it("scores and ranks fuzzy path candidates", () => {
    const paths = [
      "src/features/editor/lib/indent.ts",
      "crates/phantom-protocol/src/wire.rs",
      "src/features/terminal/lib/ptyWire.ts",
    ];
    const hits = kernel.fuzzyScorePaths("wire.rs", paths, 5);
    expect(hits.length).toBe(1);
    expect(hits[0].index).toBe(1);
  });
});

describe("@phantom/wasm loader and WASM adapter", () => {
  it("wraps WASM exports cleanly and converts field shapes", () => {
    const mockExports: PhantomWasmExports = {
      protocol_version: vi.fn(() => "1.0.0"),
      decode_ai_stream_packet: vi.fn(() =>
        JSON.stringify({ req_id: 9, kind: "error", payload: [101, 114, 114] }),
      ),
      decode_pty_frames: vi.fn(() => "[]"),
      parse_osc7_cwd: vi.fn(() => "/home/me"),
      validate_osc52: vi.fn(() => "copied"),
      parse_osc133: vi.fn(() =>
        JSON.stringify({ marker: "command_end", exit_code: 2 }),
      ),
      parse_osc777_agent: vi.fn(() =>
        JSON.stringify({ agent: "gemini", event: "working" }),
      ),
      normalize_path: vi.fn(() => "C:/Users/me"),
      is_secret_path: vi.fn(() => true),
      is_write_blocked: vi.fn(() => true),
      fuzzy_score_paths: vi.fn(() => JSON.stringify([{ index: 2, score: 88 }])),
    };

    const kernel = createPhantomKernel(mockExports);
    expect(kernel.backend).toBe("wasm");
    expect(kernel.protocolVersion()).toBe("1.0.0");
    expect(kernel.decodeAiStreamPacket(new Uint8Array())).toEqual({
      reqId: 9,
      kind: "error",
      payload: new Uint8Array([101, 114, 114]),
    });
    expect(kernel.parseOsc133("D;2")).toEqual({
      marker: "command_end",
      exitCode: 2,
    });
    expect(kernel.parseOsc777Agent("notify;Terax;gemini;working")).toEqual({
      agent: "gemini",
      event: "working",
    });
    expect(kernel.fuzzyScorePaths("wire", ["a", "b", "c"], 5)).toEqual([
      { index: 2, score: 88 },
    ]);
  });

  it("uses WASM when loader succeeds and falls back when absent", async () => {
    const fallback = await loadPhantomWasm(async () => null);
    expect(fallback.backend).toBe("fallback");

    const fromError = await loadPhantomWasm(async () => {
      throw new Error("missing pkg");
    });
    expect(fromError.backend).toBe("fallback");

    const loaded = await loadPhantomWasm(async () => ({
      protocol_version: () => "1.0.0",
      decode_ai_stream_packet: () =>
        JSON.stringify({ req_id: 1, kind: "end", payload: [] }),
      decode_pty_frames: () => "[]",
      parse_osc7_cwd: () => undefined,
      validate_osc52: () => undefined,
      parse_osc133: () => undefined,
      parse_osc777_agent: () => undefined,
      normalize_path: (p) => p,
      is_secret_path: () => false,
      is_write_blocked: () => false,
      fuzzy_score_paths: () => "[]",
    }));
    expect(loaded.backend).toBe("wasm");
  });
});
