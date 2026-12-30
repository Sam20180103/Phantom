import { describe, expect, it } from "vitest";
import {
  formatPairString,
  formatPeerPairString,
  formatSystemCertCommands,
  normalizeHubUrl,
  PAIR_PREFIX,
  parsePairString,
  parsePeerPairString,
  PEER_PAIR_PREFIX,
} from "@/features/room/lib/pairCode";

describe("normalizeHubUrl", () => {
  it("adds https when scheme is omitted and strips trailing slashes", () => {
    expect(normalizeHubUrl("100.64.0.16:8099///")).toBe(
      "https://100.64.0.16:8099",
    );
    expect(normalizeHubUrl("  http://localhost:8099/  ")).toBe(
      "http://localhost:8099",
    );
    expect(normalizeHubUrl("   ")).toBe("");
  });
});

describe("pairCode format and parse", () => {
  it("round-trips a full pairing payload with CA fingerprint", () => {
    const encoded = formatPairString({
      url: "https://100.64.0.16:8099/",
      code: "PAIR-9F2A-7C1D",
      caSha256: "AA:BB:CC:DD",
    });
    expect(encoded.startsWith(PAIR_PREFIX)).toBe(true);
    const parsed = parsePairString(encoded);
    expect(parsed).toEqual({
      ok: true,
      data: {
        url: "https://100.64.0.16:8099",
        code: "PAIR-9F2A-7C1D",
        caSha256: "AA:BB:CC:DD",
      },
    });
  });

  it("round-trips a payload without caSha256", () => {
    const encoded = formatPairString({
      url: "100.64.0.16:8099",
      code: "ABCD1234",
    });
    const parsed = parsePairString(`  ${encoded}  `);
    expect(parsed).toEqual({
      ok: true,
      data: {
        url: "https://100.64.0.16:8099",
        code: "ABCD1234",
        caSha256: undefined,
      },
    });
  });

  it("rejects empty, wrong-prefix, malformed, or incomplete strings", () => {
    expect(parsePairString("").ok).toBe(false);
    expect(parsePairString("https://example.com").ok).toBe(false);
    expect(parsePairString("phantom-pair://!!!not-base64!!!").ok).toBe(false);

    const missingCode = `${PAIR_PREFIX}${btoa(JSON.stringify({ url: "https://h:8099" }))}`;
    expect(parsePairString(missingCode).ok).toBe(false);

    const missingUrl = `${PAIR_PREFIX}${btoa(JSON.stringify({ code: "1234" }))}`;
    expect(parsePairString(missingUrl).ok).toBe(false);
  });

  it("round-trips phantom-peer:// strings and distinguishes them from device pair codes", () => {
    const peerStr = formatPeerPairString({
      url: "https://100.64.0.13:8099/",
      code: "PEER-CODE-1",
      caSha256: "AA:BB",
      peerName: "mac-studio",
    });
    expect(peerStr.startsWith(PEER_PAIR_PREFIX)).toBe(true);
    expect(parsePeerPairString(peerStr)).toEqual({
      ok: true,
      data: {
        url: "https://100.64.0.13:8099",
        code: "PEER-CODE-1",
        caSha256: "AA:BB",
        tlsSha256: undefined,
        peerName: "mac-studio",
      },
    });
    expect(parsePairString(peerStr).ok).toBe(false);
    const devStr = formatPairString({
      url: "https://100.64.0.13:8099",
      code: "DEV-CODE-1",
    });
    expect(parsePeerPairString(devStr).ok).toBe(false);
  });
});

describe("formatSystemCertCommands", () => {
  it("builds OS-specific trust commands with the given filename", () => {
    const cmds = formatSystemCertCommands("custom-ca.pem");
    expect(cmds.macos).toContain("security add-trusted-cert");
    expect(cmds.macos).toContain("custom-ca.pem");
    expect(cmds.linux).toContain("update-ca-certificates");
    expect(cmds.windows).toContain("certutil");
  });
});
