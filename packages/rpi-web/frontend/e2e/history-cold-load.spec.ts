import { test, expect, type Page } from "@playwright/test";

const sessionId = "session-1";
const snapshotRoute = (url: URL) =>
  url.pathname === `/api/v1/sessions/${sessionId}/snapshot`;

const capabilities = {
  protocol: "rpi",
  version: "9.9.9",
  piCompatibilityTarget: "1.2.0",
  supportedCommands: [
    "get_state",
    "get_messages",
    "get_history",
    "get_stats",
    "get_queue",
    "prompt",
    "abort",
  ],
  supportedActions: ["history", "queue", "queue_status"],
  sessionPush: true,
  sessionWebSocket: false,
  nativeMessageQueries: true,
};

function response(data: Record<string, unknown>, command: string) {
  return {
    type: "response",
    command,
    success: true,
    data,
  };
}

const messages = Array.from({ length: 20 }, (_, index) => ({
  role: "user",
  entryId: `scroll-current-${index}`,
  content: `Current message ${index}\nSecond line\nThird line\nFourth line`,
}));

async function mockHost(page: Page) {
  await page.addInitScript(() => {
    localStorage.setItem("rpi-web-language", "zh");
  });
  await page.route("**/api/v1/auth", (route) =>
    route.fulfill({ json: { required: false, authenticated: true } }),
  );
  await page.route("**/api/v1/capabilities", (route) =>
    route.fulfill({ json: capabilities }),
  );
  await page.route("**/api/v1/projects", (route) =>
    route.fulfill({
      json: {
        projects: [
          { id: "project-a", name: "pi-rust", path: "/workspace/pi-rust" },
        ],
        defaultProjectId: "project-a",
      },
    }),
  );
  await page.route("**/api/v1/sessions", (route) => {
    if (route.request().method() === "POST")
      return route.fulfill({
        status: 201,
        json: {
          sessionId,
          projectId: "project-a",
          status: "ready",
        },
      });
    return route.fulfill({
      json: {
        sessions: [
          {
            sessionId,
            projectId: "project-a",
            title: "Mock session",
            status: "ready",
            createdAt: 1_800_000_000_000,
            updatedAt: 1_800_000_000_100,
            lastSeq: 4,
            error: null,
            relation: null,
            parentSessionId: null,
            forkEntryId: null,
            latestSettlement: null,
          },
        ],
      },
    });
  });
  await page.route(snapshotRoute, (route) =>
    route.fulfill({
      json: {
        sessionId,
        messages,
        events: [],
        lastSeq: 4,
        leafId: "leaf-1",
        firstId: "scroll-current-0",
        hasMore: true,
        pendingResume: false,
        status: "ready",
      },
    }),
  );
  await page.route("**/api/v1/**", async (route) => {
    const url = new URL(route.request().url());
    if (url.pathname === `/api/v1/sessions/${sessionId}/open`)
      return route.fulfill({
        json: { sessionId, projectId: "project-a", status: "ready" },
      });
    if (url.pathname.endsWith("/run-timings/query"))
      return route.fulfill({ json: { runs: [] } });
    if (url.pathname === `/api/v1/sessions/${sessionId}`)
      return route.fulfill({
        json: { sessionId, projectId: "project-a", status: "ready" },
      });
    if (url.pathname.endsWith("/events")) {
      if (url.pathname.includes(`/sessions/${sessionId}/`))
        return route.fulfill({
          contentType: "text/event-stream",
          body: 'id: 4\nevent: ready\ndata: {"type":"ready"}\n\n',
        });
      return route.fulfill({ status: 204 });
    }
    const body = route.request().postDataJSON?.();
    if (body?.type === "get_queue")
      return route.fulfill({
        json: response({ items: [], count: 0 }, body.type),
      });
    if (body?.type === "get_stats")
      return route.fulfill({ json: response({ messageCount: 20 }, body.type) });
    if (body?.type === "get_state")
      return route.fulfill({
        json: response(
          {
            sessionId,
            leafId: "leaf-1",
            status: "ready",
            queue: { steeringCount: 0, followUpCount: 0 },
            stats: {
              messageCount: 20,
              cachedTokens: 0,
              uncachedTokens: 0,
              totalTokens: 0,
              costTotal: 0,
            },
          },
          "get_state",
        ),
      });
    if (body?.type === "get_history")
      return route.fulfill({
        json: response(
          {
            records: [],
            total: 0,
            limit: 100,
            hasMore: false,
            firstSeq: null,
            lastSeq: null,
            openOperations: [],
          },
          "get_history",
        ),
      });
    return route.fallback();
  });
}

async function scrollPagingTo(page: Page, top: number) {
  await page.locator(".transcript").evaluate(async (element, value) => {
    element.scrollTop = value;
    element.dispatchEvent(new Event("scroll", { bubbles: true }));
    await new Promise<void>((resolve) =>
      requestAnimationFrame(() => requestAnimationFrame(() => resolve())),
    );
  }, top);
}

for (const reducedMotion of ["no-preference", "reduce"] as const) {
  test(`cold load spins and retries transient failures without a tap (reducedMotion=${reducedMotion})`, async ({
    page,
  }) => {
    await page.setViewportSize({ width: 390, height: 844 });
    await page.emulateMedia({ reducedMotion });
    await mockHost(page);
    let requests = 0;
    let releaseThird!: () => void;
    const thirdGate = new Promise<void>((resolve) => {
      releaseThird = resolve;
    });
    await page.route(
      `**/api/v1/sessions/${sessionId}/commands`,
      async (route) => {
        const body = route.request().postDataJSON();
        if (body.type !== "get_messages" || !body.beforeId)
          return route.fallback();
        requests++;
        if (requests <= 2) {
          return route.fulfill({
            status: 503,
            json: { error: "Temporary earlier history failure" },
          });
        }
        // Hold the third attempt so we can observe the live loading state.
        await thirdGate;
        return route.fulfill({
          json: response(
            {
              messages: Array.from({ length: 12 }, (_, i) => ({
                role: "user",
                entryId: `cold-${i}`,
                content: `Cold loaded earlier message ${i}\nLine 2\nLine 3\nLine 4`,
              })),
              firstId: "cold-0",
              hasMore: false,
            },
            "get_messages",
          ),
        });
      },
    );

    await page.goto("/");
    await expect.poll(() => requests, { timeout: 8_000 }).toBe(3);

    // Third attempt is now in flight after two automatic failures, with no tap.
    await expect.poll(() => requests, { timeout: 8_000 }).toBe(3);
    const button = page.getByRole("button", { name: "加载更早的消息" });
    await expect(button).toBeDisabled();
    await expect(button.locator("svg.spin")).toBeVisible();
    await expect(button).toContainText("正在加载更早的消息…");

    // The ring must actually rotate: transform changes over time even under
    // prefers-reduced-motion (phone battery-saver mode).
    const svg = button.locator("svg");
    const first = await svg.evaluate(
      (el) => new DOMMatrix(getComputedStyle(el).transform).a,
    );
    await page.waitForTimeout(250);
    const second = await svg.evaluate(
      (el) => new DOMMatrix(getComputedStyle(el).transform).a,
    );
    expect(Math.abs(second - first)).toBeGreaterThan(0.01);

    // Release the response: history prepends automatically without tapping.
    releaseThird();
    await expect
      .poll(() => page.locator(".message.user").count())
      .toBeGreaterThan(20);
    await expect(page.locator(".message.user").first()).toContainText(
      "Cold loaded earlier message 0",
    );
    await expect(button).toHaveCount(0);
    expect(requests).toBe(3);
  });
}

test("tapping Load earlier keeps the visible message in place", async ({
  page,
}) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await mockHost(page);
  const older = Array.from({ length: 12 }, (_, index) => ({
    role: "user",
    entryId: `older-${index}`,
    content: `Tap loaded history ${index}\nSecond line\nThird line\nFourth line`,
  }));
  await page.route(`**/api/v1/sessions/${sessionId}/commands`, (route) => {
    const body = route.request().postDataJSON();
    if (body.type !== "get_messages" || !body.beforeId) return route.fallback();
    const expanded = body.beforeId === "scroll-current-0";
    const messages = expanded
      ? Array.from({ length: 48 }, (_, i) => ({
          role: "user",
          entryId: `fill-${i}`,
          content: `Fill ${i}\nSecond line\nThird line\nFourth line`,
        }))
      : older;
    return route.fulfill({
      json: response(
        {
          messages,
          firstId: messages[0].entryId,
          hasMore: expanded,
        },
        "get_messages",
      ),
    });
  });

  await page.goto("/");
  await expect(page.locator(".message.user")).toHaveCount(68);
  await scrollPagingTo(page, 300);
  const anchor = await visiblePagingAnchor(page);
  const button = page.getByRole("button", { name: "加载更早的消息" });
  await button.evaluate((element) => element.click());
  await expect(page.locator(".message.user")).toHaveCount(80);
  await expect(page.locator(".message.user").first()).toContainText(
    "Tap loaded history 0",
  );
  await expectPagingAnchor(page, anchor);
});

test("a stalled earlier-page read times out and retries instead of spinning forever", async ({
  page,
}) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await page.clock.install();
  await mockHost(page);
  let requests = 0;
  const failedUrls: string[] = [];
  page.on("requestfailed", (req) => {
    if (req.url().includes(`/sessions/${sessionId}/commands`))
      failedUrls.push(req.failure()?.errorText ?? "failed");
  });
  await page.route(
    `**/api/v1/sessions/${sessionId}/commands`,
    async (route) => {
      const body = route.request().postDataJSON();
      if (body.type !== "get_messages" || !body.beforeId)
        return route.fallback();
      requests++;
      if (requests === 1) {
        // Never answer: emulate a host stuck on a long cold read.
        await new Promise<void>(() => {});
        return;
      }
      if (requests === 2) {
        // First recovered page fills the viewport, leaving a retryable top state.
        return route.fulfill({
          json: response(
            {
              messages: Array.from({ length: 48 }, (_, i) => ({
                role: "user",
                entryId: `fill-${i}`,
                content: `Fill ${i}\nLine 2\nLine 3`,
              })),
              firstId: "fill-0",
              hasMore: true,
            },
            "get_messages",
          ),
        });
      }
      return route.fulfill({
        json: response(
          {
            messages: Array.from({ length: 12 }, (_, i) => ({
              role: "user",
              entryId: `after-timeout-${i}`,
              content: `Recovered after timeout ${i}\nLine 2\nLine 3`,
            })),
            firstId: "after-timeout-0",
            hasMore: false,
          },
          "get_messages",
        ),
      });
    },
  );

  await page.goto("/");
  await expect.poll(() => requests).toBe(1);
  await page.clock.runFor(200);
  const button = page.getByRole("button", { name: "加载更早的消息" });
  await expect(button).toBeDisabled();

  // Advance past the 20s request timeout plus the first 400ms backoff.
  await page.clock.runFor(21_000);
  await expect.poll(() => requests).toBe(2);
  await expect(page.locator(".message.user")).toHaveCount(68);
  await expect(page.locator(".message.user").first()).toContainText("Fill 0");
  expect(failedUrls.some((reason) => reason.includes("ABORTED"))).toBe(true);
});

test("two upward gestures or reaching the top load continuous history without a tap", async ({
  page,
}) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await mockHost(page);
  const cursors: string[] = [];
  await page.route(
    `**/api/v1/sessions/${sessionId}/commands`,
    async (route) => {
      const body = route.request().postDataJSON();
      if (body.type !== "get_messages" || !body.beforeId)
        return route.fallback();
      cursors.push(body.beforeId);
      const n = cursors.length;
      const older = Array.from({ length: 48 }, (_, i) => ({
        role: "user",
        entryId: `page-${n}-${i}`,
        content: `Earlier ${n} row ${i}\nSecond line\nThird line\nFourth line`,
      }));
      return route.fulfill({
        json: response(
          { messages: older, firstId: older[0].entryId, hasMore: n < 5 },
          "get_messages",
        ),
      });
    },
  );
  await page.goto("/");
  await expect.poll(() => cursors.length).toBe(1);
  await expect(page.locator(".message.user")).toHaveCount(68);
  await page.waitForTimeout(300);

  // Two deliberate upward gestures load the next page without tapping the button.
  await scrollPagingTo(page, 1000);
  await scrollPagingTo(page, 960);
  await scrollPagingTo(page, 1200);
  await scrollPagingTo(page, 1000);
  await scrollPagingTo(page, 960);
  await expect.poll(() => cursors.length).toBeGreaterThanOrEqual(2);
  await page.waitForTimeout(600);
  const anchor = await visiblePagingAnchor(page);
  const beforeTop = cursors.length;

  // Reaching the top loads again without a tap and keeps the visible row stable.
  await scrollPagingTo(page, 0);
  await expect.poll(() => cursors.length).toBeGreaterThan(beforeTop);
  const topAnchor = await visiblePagingAnchor(page);
  await page.waitForTimeout(300);
  await expectPagingAnchor(page, topAnchor);
});

test("history loads one message at a time instead of jumping a whole 12-row block", async ({
  page,
}) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await mockHost(page);
  const older = Array.from({ length: 12 }, (_, index) => ({
    role: "user",
    entryId: `block-${index}`,
    content: `Block row ${index}\nSecond line\nThird line\nFourth line`,
  }));
  await page.route(`**/api/v1/sessions/${sessionId}/commands`, (route) => {
    const body = route.request().postDataJSON();
    if (body.type !== "get_messages" || !body.beforeId) return route.fallback();
    const older = Array.from({ length: 12 }, (_, i) => ({
      role: "user",
      entryId: `block-${i}`,
      content: `Block row ${i}\nSecond line\nThird line\nFourth line`,
    }));
    const messages =
      body.beforeId === "scroll-current-0"
        ? Array.from({ length: 48 }, (_, i) => ({
            role: "user",
            entryId: `fill-${i}`,
            content: `Fill ${i}\nSecond line\nThird line\nFourth line`,
          }))
        : older;
    return route.fulfill({
      json: response(
        {
          messages,
          firstId: messages[0].entryId,
          hasMore: body.beforeId === "scroll-current-0",
        },
        "get_messages",
      ),
    });
  });
  await page.goto("/");
  await expect(page.locator(".message.user")).toHaveCount(68);
  await scrollPagingTo(page, 300);
  await page.waitForTimeout(100);
  const anchor = await visiblePagingAnchor(page);

  await page
    .getByRole("button", { name: "加载更早的消息" })
    .evaluate((element) => element.click());
  await expect(page.locator(".message.user")).toHaveCount(80);
  // The reader stays on the same message (e.g. 36 -> 35) rather than jumping
  // to the top of the freshly prepended 12-row disclosure block (e.g. 24).
  await expectPagingAnchor(page, anchor);
});

async function visiblePagingAnchor(page: Page) {
  return page.locator(".transcript").evaluate((element) => {
    const top = element.getBoundingClientRect().top;
    const row = Array.from(
      element.querySelectorAll("[data-transcript-row]"),
    ).find((item) => item.getBoundingClientRect().bottom > top + 20);
    if (!row) throw new Error("Expected a visible transcript row");
    return {
      id: row.getAttribute("data-transcript-row")!,
      offset: row.getBoundingClientRect().top - top,
    };
  });
}

async function expectPagingAnchor(
  page: Page,
  anchor: { id: string; offset: number },
) {
  await expect
    .poll(() =>
      page.locator(".transcript").evaluate((element, saved) => {
        const row = Array.from(
          element.querySelectorAll("[data-transcript-row]"),
        ).find((item) => item.getAttribute("data-transcript-row") === saved.id);
        if (!row) return Number.MAX_SAFE_INTEGER;
        return Math.abs(
          row.getBoundingClientRect().top -
            element.getBoundingClientRect().top -
            saved.offset,
        );
      }, anchor),
    )
    .toBeLessThanOrEqual(3);
}
