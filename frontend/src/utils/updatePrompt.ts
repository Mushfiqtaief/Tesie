import { api } from "../api";

const DISMISS_STORAGE_KEY = "tesie_update_prompt_dismissed";

interface StoredDismissal {
  date: string;
  version: string;
}

export function todayLocalDateKey(now = new Date()): string {
  const y = now.getFullYear();
  const m = String(now.getMonth() + 1).padStart(2, "0");
  const d = String(now.getDate()).padStart(2, "0");
  return `${y}-${m}-${d}`;
}

export function isUpdatePromptDismissedToday(version: string): boolean {
  try {
    const raw = localStorage.getItem(DISMISS_STORAGE_KEY);
    if (!raw) return false;
    const parsed = JSON.parse(raw) as Partial<StoredDismissal> | null;
    if (!parsed || typeof parsed.date !== "string" || typeof parsed.version !== "string") {
      return false;
    }
    return parsed.date === todayLocalDateKey() && parsed.version === version;
  } catch {
    return false;
  }
}

export function dismissUpdatePromptForToday(version: string): void {
  try {
    const payload: StoredDismissal = {
      date: todayLocalDateKey(),
      version,
    };
    localStorage.setItem(DISMISS_STORAGE_KEY, JSON.stringify(payload));
  } catch {
    // ignore storage errors
  }
}

function sleep(ms: number): Promise<void> {
  return new Promise((resolve) => window.setTimeout(resolve, ms));
}

export async function waitForGatewayAfterUpdate(
  targetVersion?: string | null,
  timeoutMs = 45_000,
): Promise<{ online: boolean; version?: string }> {
  const deadline = Date.now() + timeoutMs;
  // Give the detached updater script a moment to stop the old gateway process.
  await sleep(2200);
  let sawDisconnect = false;

  while (Date.now() < deadline) {
    try {
      const settings = await api.getFullSettings();
      const liveVersion = settings.system?.version;
      if (targetVersion && liveVersion === targetVersion) {
        return { online: true, version: liveVersion };
      }
      if (sawDisconnect) {
        return { online: true, version: liveVersion };
      }
    } catch {
      sawDisconnect = true;
    }
    await sleep(1500);
  }

  return { online: false };
}
