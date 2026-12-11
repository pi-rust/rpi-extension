import { expect, type Page, type Route } from "@playwright/test";

// An independent, fail-closed host: no prompt, mutation, real SSE or native host.
// POST open and run-timings/query are the existing read-only Web contracts.
export const A = "trace-a";
const B = "trace-b",
  projectId = "trace-project";
const titles = { [A]: "Removal Alpha", [B]: "Removal Beta" };
// Fixture clock for session metadata. It must stay inside the startup
// auto-archive window (enabled by default at 15 days), otherwise the page's
// boot sweep archives fixture sessions — through `session_bulk_metadata` when
// the host advertises it, or the per-session `session_metadata` fallback —
// before a test can interact with them. A fixed anchor keeps the specs
// deterministic while remaining recent.
const epoch = 1_800_000_000_000;
type Json = Record<string, unknown>;
type Call = { id: string; kind: string; body: Json };
type Bridge = Window & {
  __removeTraceEmit: (
    id: string,
    type: string,
    data: Json,
    lastEventId: string,
  ) => number;
  __removeTraceClose: () => void;
  __removeTraceConnections: (id: string) => number;
};
const reads = [
  "get_state",
  "get_messages",
  "get_queue",
  "get_stats",
  "get_history",
  "get_auth_status",
  "get_available_models",
  "get_available_thinking_levels",
  // The composer model menu is the only entry to the runtime settings sheet;
  // advertising support (without allowing set_model POSTs) makes that entry
  // render in tests that drive the details and settings sheets.
  "set_model",
];
const envelope = (command: string, data: unknown) => ({
  type: "response",
  command,
  success: true,
  data,
});
function gate() {
  let release!: () => void;
  const promise = new Promise<void>((resolve) => {
    release = resolve;
  });
  return { promise, release };
}
// Two animation frames let React commit and the browser lay the result out, so
// geometry and row assertions read the settled DOM instead of a pending render.
async function rendered(page: Page) {
  await page.evaluate(
    () =>
      new Promise<void>((resolve) =>
        requestAnimationFrame(() => requestAnimationFrame(() => resolve())),
      ),
  );
}
function user(id: string, content = `Loaded question ${id}`): Json {
  return { role: "user", entryId: `${id}-user`, timestamp: epoch, content };
}
function assistant(id: string, extra: Json = {}): Json {
  return {
    role: "assistant",
    entryId: `${id}-assistant`,
    timestamp: epoch + 100,
    model: "historical-model",
    provider: "historical-provider",
    stopReason: "stop",
    content: [{ type: "text", text: `Loaded answer ${id}` }],
    ...extra,
  };
}
function history(id = A): Json[] {
  return [
    user(id),
    assistant(id, {
      content: [
        { type: "text", text: `Loaded answer ${id}` },
        {
          type: "toolCall",
          id: `${id}-read`,
          name: "read",
          arguments: { path: "notes.txt" },
          webTiming: { elapsedMs: 25, running: false },
        },
      ],
    }),
    {
      role: "toolResult",
      entryId: `${id}-result`,
      timestamp: epoch + 200,
      toolCallId: `${id}-read`,
      toolName: "read",
      content: [{ type: "text", text: "Fixture file contents" }],
      isError: false,
      webTiming: { elapsedMs: 25, running: false },
    },
  ];
}
function snapshot(
  id: string,
  messages: Json[] = history(id),
  extra: Json = {},
): Json {
  return {
    sessionId: id,
    status: "ready",
    lastSeq: 10,
    messages,
    events: [],
    total: messages.length,
    truncated: false,
    hasMore: false,
    firstId: messages[0]?.entryId ?? null,
    lastId: messages.at(-1)?.entryId ?? null,
    leafId: `${id}-leaf`,
    pendingResume: false,
    pendingDialogs: [],
    latestSettlement: null,
    ...extra,
  };
}

export class MockHost {
  snapshots: Record<string, Json> = { [A]: snapshot(A), [B]: snapshot(B) };
  older: Record<string, Json> = {};
  timings: Json[] = [];
  snapshotUnauthorized = false;
  calls: Call[] = [];
  unexpected: string[] = [];
  private closing = false;
  private holds = new Map<string, ReturnType<typeof gate>>();
  constructor(readonly page: Page) {}
  count(id: string, kind: string) {
    return this.calls.filter((c) => c.id === id && c.kind === kind).length;
  }
  hold(id: string, kind: string) {
    const ticket = gate();
    this.holds.set(`${id}:${kind}`, ticket);
    return {
      release: () => {
        this.holds.delete(`${id}:${kind}`);
        ticket.release();
      },
    };
  }
  private summary(id: string) {
    return {
      sessionId: id,
      projectId,
      title: titles[id as keyof typeof titles],
      status: this.snapshots[id].status,
      createdAt: epoch,
      updatedAt: epoch + (id === A ? 100 : 0),
      lastSeq: this.snapshots[id].lastSeq,
      latestSettlement: this.snapshots[id].latestSettlement,
      error: null,
      pinned: false,
      archived: false,
    };
  }
  async install() {
    await this.page.addInitScript(() => {
      if (!localStorage.getItem("rpi-web-language"))
        localStorage.setItem("rpi-web-language", "en");
      const sources = new Set<MockEventSource>();
      class MockEventSource extends EventTarget {
        static CONNECTING = 0;
        static OPEN = 1;
        static CLOSED = 2;
        CONNECTING = 0;
        OPEN = 1;
        CLOSED = 2;
        readyState = 0;
        url: string;
        withCredentials = false;
        sessionId: string;
        onopen: ((event: Event) => void) | null = null;
        onerror: ((event: Event) => void) | null = null;
        onmessage: ((event: MessageEvent) => void) | null = null;
        constructor(url: string | URL) {
          super();
          this.url = new URL(String(url), location.href).href;
          this.sessionId =
            new URL(this.url).pathname.match(
              /\/sessions\/([^/]+)\/events$/,
            )?.[1] ?? "";
          sources.add(this);
          queueMicrotask(() => {
            if (this.readyState === 2) return;
            this.readyState = 1;
            const event = new Event("open");
            this.dispatchEvent(event);
            this.onopen?.(event);
          });
        }
        close() {
          this.readyState = 2;
          sources.delete(this);
        }
      }
      Object.defineProperty(window, "EventSource", {
        configurable: true,
        value: MockEventSource,
      });
      const bridge = window as unknown as Bridge;
      bridge.__removeTraceConnections = (id) =>
        [...sources].filter((s) => s.sessionId === id && s.readyState === 1)
          .length;
      bridge.__removeTraceEmit = (id, type, data, lastEventId) => {
        let delivered = 0;
        for (const source of sources) {
          if (source.sessionId !== id || source.readyState !== 1) continue;
          source.dispatchEvent(
            new MessageEvent(type, { data: JSON.stringify(data), lastEventId }),
          );
          delivered++;
        }
        return delivered;
      };
      bridge.__removeTraceClose = () => {
        for (const source of [...sources]) source.close();
      };
    });
    await this.page.route("**/api/**", async (route: Route) => {
      const request = route.request(),
        path = new URL(request.url()).pathname,
        method = request.method();
      const reject = async (reason = "") => {
        this.unexpected.push(`${method} ${path} ${reason}`.trim());
        await route.fulfill({
          status: 501,
          json: { error: "Unexpected API in removal regression mock" },
        });
      };
      if (method === "GET" && path === "/api/v1/auth")
        return route.fulfill({
          json: { required: false, authenticated: true },
        });
      if (method === "GET" && path === "/api/v1/capabilities")
        return route.fulfill({
          json: {
            protocol: "rpi",
            supportedCommands: reads,
            supportedActions: [
              "projects",
              "session_organization",
              "clone",
              "history",
              "queue",
              "stats",
              "provider_auth",
            ],
            parityComplete: false,
          },
        });
      if (method === "GET" && path === "/api/v1/projects")
        return route.fulfill({
          json: {
            projects: [
              {
                id: projectId,
                name: "Removal project",
                path: "/mock/removal",
                archived: false,
              },
            ],
            defaultProjectId: projectId,
            projectsRoot: "/mock",
          },
        });
      // The Inspector's read-only resource catalog is mounted whenever the
      // Inspector is open; return an empty catalog for both scopes.
      if (
        method === "GET" &&
        path === `/api/v1/projects/${projectId}/resources`
      )
        return route.fulfill({
          json: {
            version: 1,
            success: true,
            operation: "list",
            scope: new URL(request.url()).searchParams.get("scope"),
            data: { outcome: "observed", resources: [], diagnostics: [] },
          },
        });
      if (method === "GET" && path === "/api/v1/sessions")
        return route.fulfill({
          json: { sessions: [this.summary(A), this.summary(B)] },
        });
      const match = path.match(
        /^\/api\/v1\/sessions\/([^/]+)\/(open|snapshot|commands|run-timings\/query)$/,
      );
      // In particular, real EventSource /events is never admitted, even on GET.
      if (!match || ![A, B].includes(match[1])) return reject();
      const [, id, action] = match;
      if (method !== (action === "snapshot" ? "GET" : "POST"))
        return reject("wrong method");
      const body =
        action === "commands" || action === "run-timings/query"
          ? (request.postDataJSON() as Json)
          : {};
      const kind = action === "commands" ? String(body.type) : action;
      if (action === "commands" && !reads.includes(kind))
        return reject(`unplanned mutation ${kind}`);
      this.calls.push({ id, kind, body });
      // Capture before a gate: late A replies exercise the real navigation guard.
      const frame = structuredClone(this.snapshots[id]);
      try {
        const hold = this.holds.get(`${id}:${kind}`);
        if (hold) await hold.promise;
        if (kind === "open")
          return await route.fulfill({ json: this.summary(id) });
        if (kind === "snapshot")
          return await route.fulfill(
            this.snapshotUnauthorized
              ? { status: 401, json: { error: "Mock access expired" } }
              : { json: frame },
          );
        if (kind === "run-timings/query")
          return await route.fulfill({
            json: {
              timings: this.timings,
              complete: true,
              cursor: null,
              scannedBytes: 0,
              totalBytes: 0,
            },
          });
        const data: Record<string, unknown> = {
          get_state: {
            sessionId: id,
            modelId: "runtime-current-model",
            provider: "runtime-current-provider",
            thinkingLevel: "high",
            activeOperation: null,
            activeTools: [],
            queue: { steeringCount: 0, followUpCount: 0 },
          },
          get_messages: this.older[id] ?? {
            messages: [],
            total: 0,
            hasMore: false,
            firstId: null,
          },
          get_queue: { items: [], count: 0 },
          get_stats: { messageCount: 3, totalTokens: 0, costTotal: 0 },
          get_history: {
            records: [],
            total: 0,
            limit: 40,
            hasMore: false,
            openOperations: [],
          },
          get_auth_status: { providers: [] },
          get_available_models: {
            models: [
              {
                id: "runtime-current-model",
                name: "Current model",
                provider: "runtime-current-provider",
              },
            ],
          },
        };
        return await route.fulfill({ json: envelope(kind, data[kind]) });
      } catch (error) {
        if (!this.closing && !request.failure()) throw error;
      }
    });
  }
  async emit(id: string, seq: number, event: Json) {
    await expect
      .poll(() =>
        this.page.evaluate(
          (id) => (window as unknown as Bridge).__removeTraceConnections(id),
          id,
        ),
      )
      .toBe(1);
    const delivered = await this.page.evaluate(
      ({ id, seq, event }) =>
        (window as unknown as Bridge).__removeTraceEmit(
          id,
          String(event.type),
          { ...event, seq },
          String(seq),
        ),
      { id, seq, event },
    );
    expect(delivered).toBe(1);
    await rendered(this.page);
  }
  async boundary(id: string, seq: number, event: Json, extra: Json = {}) {
    const before = this.count(id, "snapshot");
    // App refreshes at start/settlement. Advance the mocked durable cursor first.
    this.snapshots[id] = {
      ...this.snapshots[id],
      lastSeq: seq,
      status: event.type === "agent_start" ? "running" : "ready",
      events: [{ seq, event: { ...event, seq } }],
      ...extra,
    };
    const response = this.page.waitForResponse(
      (r) => new URL(r.url()).pathname === `/api/v1/sessions/${id}/snapshot`,
    );
    await this.emit(id, seq, event);
    await response;
    await expect.poll(() => this.count(id, "snapshot")).toBe(before + 1);
    await rendered(this.page);
  }
  async dispose() {
    this.closing = true;
    for (const hold of this.holds.values()) hold.release();
    this.holds.clear();
    if (!this.page.isClosed())
      await this.page.evaluate(() =>
        (window as unknown as Bridge).__removeTraceClose?.(),
      );
    await this.page.unrouteAll({ behavior: "wait" });
  }
}

export async function ready(page: Page, host: MockHost, id = A) {
  await expect
    .poll(() => host.count(id, "get_state"))
    .toBeGreaterThanOrEqual(1);
  await expect
    .poll(() =>
      page.evaluate(
        (id) =>
          (window as unknown as Bridge).__removeTraceConnections(id),
        id,
      ),
    )
    .toBe(1);
  await rendered(page);
}
