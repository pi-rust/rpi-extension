import { expect, test, type Page } from "@playwright/test";
import { chooseMenuOption } from "./controls";
import { A, MockHost, ready } from "./execution-trace-removal-harness";

// The local model notice is transcript state, not trace state. These cases
// lived in the deleted execution-trace spec only because that fixture was the
// first fail-closed host; they must outlive the trace panel.

const B = "trace-b";
const titles = { [A]: "Removal Alpha", [B]: "Removal Beta" };
const flash = { id: "flash", name: "DeepSeek Flash", provider: "deepseek" };
const initial = {
  id: "runtime-current-model",
  name: "Current model",
  provider: "runtime-current-provider",
};

const user = (id: string, content = `Loaded question ${id}`) => ({
  role: "user",
  entryId: `${id}-user`,
  timestamp: 1_800_000_000_000,
  content,
});
const assistant = (id: string, text = `Loaded answer ${id}`) => ({
  role: "assistant",
  entryId: `${id}-assistant`,
  timestamp: 1_800_000_000_100,
  model: "historical-model",
  provider: "historical-provider",
  stopReason: "stop",
  content: [{ type: "text", text }],
});

async function rendered(page: Page) {
  await page.evaluate(
    () =>
      new Promise<void>((resolve) =>
        requestAnimationFrame(() => requestAnimationFrame(() => resolve())),
      ),
  );
}

/**
 * Admit exactly one explicit model selection on top of the shared harness.
 * Every other read and mutation still goes through the harness allowlist.
 */
async function noticeModelControl(page: Page, host: MockHost) {
  let selections = 0;
  await page.route("**/api/v1/capabilities", async (route) => {
    expect(route.request().method()).toBe("GET");
    await route.fulfill({
      json: {
        protocol: "rpi",
        supportedCommands: [
          "get_state",
          "get_messages",
          "get_queue",
          "get_stats",
          "get_history",
          "get_auth_status",
          "get_available_models",
          "get_available_thinking_levels",
          "set_model",
        ],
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
  });
  await page.route(`**/api/v1/sessions/${A}/commands`, async (route) => {
    const request = route.request();
    expect(request.method()).toBe("POST");
    const body = request.postDataJSON() as Record<string, unknown>;
    const kind = String(body.type);
    if (!["set_model", "get_available_models", "get_state"].includes(kind)) {
      await route.fallback();
      return;
    }
    host.calls.push({ id: A, kind, body });
    if (kind === "set_model") {
      expect(body).toMatchObject({ modelId: "flash", provider: "deepseek" });
      selections++;
      expect(selections, "one mocked set_model per UI selection").toBe(1);
    }
    const current = selections ? flash : initial;
    const data =
      kind === "get_available_models"
        ? { models: [initial, flash] }
        : kind === "get_state"
          ? {
              sessionId: A,
              modelId: current.id,
              provider: current.provider,
              thinkingLevel: "high",
              activeOperation: null,
              activeTools: [],
              queue: { steeringCount: 0, followUpCount: 0 },
            }
          : flash;
    await route.fulfill({
      json: { type: "response", command: kind, success: true, data },
    });
  });
  return {
    async choose(zh = false) {
      await chooseMenuOption(page, zh ? "选择模型" : "Choose model", {
        label: flash.name,
      });
      const notice = page.locator("[data-transcript-row]").filter({
        hasText: zh
          ? "模型 → DeepSeek Flash (deepseek)"
          : "Model → DeepSeek Flash (deepseek)",
      });
      await expect(notice).toHaveCount(1);
      expect(selections).toBe(1);
      const id = await notice.getAttribute("data-transcript-row");
      expect(id).toMatch(/^cmd-/);
      return id!;
    },
    check() {
      expect(selections).toBe(1);
      expect(host.count(A, "set_model")).toBe(1);
    },
  };
}

async function open(page: Page, host: MockHost, id = A) {
  await page.goto(`/?session=${id}`, { waitUntil: "domcontentloaded" });
  await ready(page, host, id);
}

async function noticeOrder(page: Page, expected: string[]) {
  await expect
    .poll(() =>
      page
        .locator("[data-transcript-row]")
        // Completed settlements and chronology boundaries can retain an empty
        // wrapper for bookkeeping; compare only actually rendered rows.
        .evaluateAll((rows) =>
          rows
            .filter((row) => row.childElementCount > 0)
            .map((row) => row.getAttribute("data-transcript-row")),
        ),
    )
    .toEqual(expected);
}

async function select(page: Page, id: string) {
  await page
    .getByRole("button", {
      name: new RegExp(`^${titles[id as keyof typeof titles]} `),
    })
    .click();
  await page
    .getByRole("button", {
      name: new RegExp(`^${titles[id as keyof typeof titles]}`),
    })
    .click();
  await expect(page).toHaveURL(new RegExp(`session=${id}`));
}

test("the local model notice leads new empty-session messages through three growing boundary snapshots in Chinese", async ({
  page,
}) => {
  const host = new MockHost(page);
  await host.install();
  await page.addInitScript(() =>
    localStorage.setItem("rpi-web-language", "zh"),
  );
  host.snapshots[A] = {
    ...host.snapshots[A],
    messages: [],
    total: 0,
    firstId: null,
    lastId: null,
  };
  const model = await noticeModelControl(page, host);
  await open(page, host);
  const notice = await model.choose(true);
  await noticeOrder(page, [notice]);
  const messages: string[] = [];
  for (let index = 0; index < 3; index++) {
    messages.push(`new-${index}`);
    await host.boundary(
      A,
      11 + index,
      {
        type: index === 1 ? "agent_settled" : "agent_start",
        runId: `notice-run-${index}`,
        outcome: "completed",
      },
      { messages: messages.map((id) => user(id, `New question ${id}`)) },
    );
    await noticeOrder(page, [notice, ...messages.map((id) => `${id}-user`)]);
    await expect(page.locator(`[data-transcript-row="${notice}"]`)).toHaveText(
      "模型 → DeepSeek Flash (deepseek)",
    );
  }
  expect(host.count(A, "get_messages")).toBe(0);
  model.check();
});

test("the local model notice stays between existing history and future messages while a refresh removes a transient retry", async ({
  page,
}) => {
  const host = new MockHost(page);
  await host.install();
  host.snapshots[A] = {
    ...host.snapshots[A],
    messages: [user("old"), assistant("old")],
    total: 2,
    firstId: "old-user",
    lastId: "old-assistant",
  };
  const model = await noticeModelControl(page, host);
  await open(page, host);
  const notice = await model.choose();
  await noticeOrder(page, ["old-user", "old-assistant:b0", notice]);
  await host.emit(A, 11, {
    type: "retry_scheduled",
    attempt: 1,
    maxRetries: 3,
    error: "TRANSIENT_RETRY",
  });
  await expect(
    page.locator('[data-transcript-row="retry-note"]'),
  ).toContainText("TRANSIENT_RETRY");
  await host.boundary(
    A,
    12,
    { type: "agent_settled", runId: "notice-retry", outcome: "completed" },
    {
      messages: [
        user("old"),
        assistant("old"),
        user("future"),
        assistant("future"),
      ],
    },
  );
  await noticeOrder(page, [
    "old-user",
    "old-assistant:b0",
    notice,
    "future-user",
    "future-assistant:b0",
  ]);
  await expect(page.locator('[data-transcript-row="retry-note"]')).toHaveCount(
    0,
  );
  await host.boundary(
    A,
    13,
    { type: "agent_start", runId: "notice-next" },
    {
      messages: [
        user("old"),
        assistant("old"),
        user("future"),
        assistant("future"),
        user("later"),
      ],
    },
  );
  await noticeOrder(page, [
    "old-user",
    "old-assistant:b0",
    notice,
    "future-user",
    "future-assistant:b0",
    "later-user",
  ]);
  expect(host.count(A, "get_messages")).toBe(0);
  model.check();
});

test("a same-session resync of one snapshot preserves a single model notice in its original gap", async ({
  page,
}) => {
  const host = new MockHost(page);
  await host.install();
  host.snapshots[A] = {
    ...host.snapshots[A],
    messages: [],
    total: 0,
    firstId: null,
    lastId: null,
  };
  const model = await noticeModelControl(page, host);
  await open(page, host);
  const notice = await model.choose();
  await host.boundary(
    A,
    11,
    { type: "agent_start", runId: "notice-resync" },
    { messages: [user("resync"), assistant("resync")] },
  );
  const expected = [notice, "resync-user", "resync-assistant:b0"];
  await noticeOrder(page, expected);
  for (let index = 0; index < 2; index++) {
    const before = host.count(A, "snapshot");
    await host.emit(A, 12 + index, { type: "resync_required" });
    await expect.poll(() => host.count(A, "snapshot")).toBe(before + 1);
    await ready(page, host, A);
    await noticeOrder(page, expected);
  }
  expect(host.count(A, "get_messages")).toBe(0);
  model.check();
});

test("navigation from A to B never leaks A's model notice or a held stale snapshot reply", async ({
  page,
}) => {
  const host = new MockHost(page);
  await host.install();
  host.snapshots[A] = {
    ...host.snapshots[A],
    messages: [user("a-original")],
    total: 1,
    firstId: "a-original-user",
    lastId: "a-original-user",
  };
  const model = await noticeModelControl(page, host);
  await open(page, host);
  const notice = await model.choose();
  await noticeOrder(page, ["a-original-user", notice]);
  const held = host.hold(A, "snapshot");
  host.snapshots[A] = {
    ...host.snapshots[A],
    lastSeq: 11,
    messages: [user("a-late", "STALE_A_REPLY")],
    total: 1,
    firstId: "a-late-user",
    lastId: "a-late-user",
  };
  const before = host.count(A, "snapshot");
  await host.emit(A, 11, { type: "agent_start", runId: "late-a" });
  await expect.poll(() => host.count(A, "snapshot")).toBe(before + 1);
  await select(page, B);
  await ready(page, host, B);
  const expected = [`${B}-user`, `${B}-assistant:b0`, `call-${B}-read`];
  await noticeOrder(page, expected);
  held.release();
  await rendered(page);
  await noticeOrder(page, expected);
  await expect(
    page
      .locator("[data-transcript-row]")
      .filter({ hasText: "Model → DeepSeek Flash (deepseek)" }),
  ).toHaveCount(0);
  await expect(
    page.locator(".transcript-row").filter({ hasText: "STALE_A_REPLY" }),
  ).toHaveCount(0);
  expect(host.count(B, "set_model")).toBe(0);
  expect(host.count(A, "get_messages") + host.count(B, "get_messages")).toBe(0);
  model.check();
});

test("overlapping older pagination and a boundary refresh keep the model notice before future messages", async ({
  page,
}) => {
  const host = new MockHost(page);
  await host.install();
  // A long window keeps older pagination distinct from bottom-following.
  const windowUsers = Array.from({ length: 9 }, (_, index) =>
    user(`page-window-${index}`),
  );
  const current = [user("page"), ...windowUsers, assistant("page")];
  const currentIds = [
    "page-user",
    ...windowUsers.map((m) => m.entryId),
    "page-assistant:b0",
  ];
  host.snapshots[A] = {
    ...host.snapshots[A],
    messages: current,
    total: 13,
    hasMore: true,
    firstId: "page-user",
    lastId: "page-assistant",
  };
  const model = await noticeModelControl(page, host);
  await open(page, host);
  const notice = await model.choose();
  await noticeOrder(page, [...currentIds, notice]);
  host.older[A] = {
    messages: [user("older"), assistant("older"), current[0]],
    total: 13,
    hasMore: false,
    firstId: "older-user",
  };
  expect(host.count(A, "get_messages")).toBe(0);
  await page
    .locator(
      '.toolbar button[aria-controls="conversation-timeline-navigation"]',
    )
    .click();
  await page
    .getByRole("button", {
      name: "Go to message 1: Loaded question page",
      exact: true,
    })
    .click();
  expect(host.count(A, "get_messages")).toBe(0);
  await page
    .getByRole("button", { name: "Load earlier messages", exact: true })
    .click();
  await expect.poll(() => host.count(A, "get_messages")).toBe(1);
  await noticeOrder(page, [
    "older-user",
    "older-assistant:b0",
    ...currentIds,
    notice,
  ]);
  expect(
    host.calls.find((call) => call.kind === "get_messages")?.body,
  ).toMatchObject({
    beforeId: "page-user",
    limit: 48,
  });
  await host.boundary(
    A,
    11,
    { type: "agent_settled", runId: "notice-page", outcome: "completed" },
    { messages: [...current, user("after-page")] },
  );
  await noticeOrder(page, [
    "older-user",
    "older-assistant:b0",
    ...currentIds,
    notice,
    "after-page-user",
  ]);
  expect(host.count(A, "get_messages")).toBe(1);
  model.check();
});
