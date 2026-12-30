/**
 * Unified room device credential.
 *
 * Stored in the OS keychain on desktop or the server's secret store on web,
 * never in plain preferences or localStorage.
 */

import { invoke } from "@tauri-apps/api/core";

const SERVICE = "phantom-room";
const ACCOUNT = "client-token";
const LEGACY_ACCOUNTS = ["v2-token", "v2-url"] as const;

export async function getRoomToken(): Promise<string | null> {
  try {
    const v = await invoke<string | null>("secrets_get", {
      service: SERVICE,
      account: ACCOUNT,
    });
    return v && v.length > 0 ? v : null;
  } catch {
    return null;
  }
}

export async function setRoomToken(token: string): Promise<void> {
  const trimmed = token.trim();
  if (!trimmed) {
    await invoke("secrets_delete", { service: SERVICE, account: ACCOUNT });
  } else {
    await invoke("secrets_set", {
      service: SERVICE,
      account: ACCOUNT,
      password: trimmed,
    });
  }
  await clearLegacyRoomCredentials();
}

export async function clearLegacyRoomCredentials(): Promise<void> {
  for (const account of LEGACY_ACCOUNTS) {
    try {
      await invoke("secrets_delete", { service: SERVICE, account });
    } catch {
      // Ignore missing or unavailable secret store.
    }
  }
}
