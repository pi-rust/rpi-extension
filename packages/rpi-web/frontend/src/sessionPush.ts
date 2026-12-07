const INVALIDATION_WINDOW_MS = 40;

export const SESSION_PUSH_EVENTS = ["sessions_changed", "queue_changed"] as const;

export function isPushInvalidation(event: MessageEvent<string>) {
  try {
    const data: unknown = JSON.parse(event.data);
    return data !== null && typeof data === "object" && !Array.isArray(data);
  } catch {
    return false;
  }
}

export function coalesceRefresh(
  signal: AbortSignal,
  refresh: () => Promise<unknown>,
) {
  let timer: number | undefined;
  let reading = false;
  let dirty = false;

  const invalidate = () => {
    if (signal.aborted) return;
    dirty = true;
    if (reading || timer !== undefined) return;
    timer = window.setTimeout(() => void read(), INVALIDATION_WINDOW_MS);
  };

  async function read() {
    timer = undefined;
    dirty = false;
    reading = true;
    try {
      await refresh();
    } finally {
      reading = false;
      if (dirty) invalidate();
    }
  }

  signal.addEventListener("abort", () => window.clearTimeout(timer), {
    once: true,
  });
  return invalidate;
}
