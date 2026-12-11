/* The composer stack on a phone: the footer status row, the draft box and the
   upload strip must all survive a soft keyboard and a long draft. Each case
   here failed before the layout change, with the measured failure recorded in
   the assertion message. */
import { devices, expect, test, type Page } from "@playwright/test";

const capabilities = {
  protocol: "rpi",
  version: "9.9.9",
  piCompatibilityTarget: "1.2.0",
  supportedCommands: ["get_state", "get_messages", "prompt"],
  supportedActions: ["projects", "files"],
  parityComplete: false,
};
const session = {
  sessionId: "session-1",
  projectId: "project-a",
  title: "Phone stack",
  tags: [],
  status: "ready",
  createdAt: 1_800_000_000_000,
  updatedAt: 1_800_000_000_100,
  lastSeq: 0,
  error: null,
  relation: null,
  parentSessionId: null,
  forkEntryId: null,
  latestSettlement: null,
};
const response = (data: unknown) => ({
  type: "response",
  command: "mock",
  success: true,
  data,
});

async function mockHost(page: Page, messages: unknown[]) {
  await page.route("**/api/v1/**", (route) => {
    const { pathname } = new URL(route.request().url());
    if (pathname === "/api/v1/auth")
      return route.fulfill({ json: { required: false, authenticated: true } });
    if (pathname === "/api/v1/capabilities")
      return route.fulfill({ json: capabilities });
    if (pathname === "/api/v1/projects")
      return route.fulfill({
        json: {
          projects: [
            {
              id: "project-a",
              name: "task",
              path: "/workspace/task",
              archived: false,
            },
          ],
          defaultProjectId: "project-a",
          projectsRoot: "/workspace",
        },
      });
    if (pathname === "/api/v1/sessions")
      return route.fulfill({ json: { sessions: [session] } });
    if (pathname.endsWith("/sessions/session-1"))
      return route.fulfill({
        json: response({
          ...session,
          events: [],
          lastSeq: 0,
          leafId: null,
          pendingResume: false,
        }),
      });
    if (pathname.includes("messages"))
      return route.fulfill({
        json: response({ messages, total: messages.length, hasMore: false }),
      });
    return route.fulfill({ json: response({}) });
  });
}

/**
 * Reproduce a soft keyboard: Chromium keeps the layout viewport at full height
 * and shrinks only the visual viewport.
 */
async function shrink(page: Page, visible: number) {
  await page.evaluate((height) => {
    const viewport = window.visualViewport!;
    Object.defineProperty(viewport, "height", {
      configurable: true,
      get: () => height,
    });
    Object.defineProperty(viewport, "offsetTop", {
      configurable: true,
      get: () => 0,
    });
    viewport.dispatchEvent(new Event("resize"));
  }, visible);
  await page.waitForTimeout(200);
}

async function boxes(page: Page) {
  return page.evaluate(() => {
    const box = (selector: string) => {
      const element = document.querySelector(selector) as HTMLElement | null;
      const rect = element?.getBoundingClientRect();
      return rect
        ? {
            top: Math.round(rect.top),
            bottom: Math.round(rect.bottom),
            height: Math.round(rect.height),
          }
        : null;
    };
    return {
      visible: Math.round(window.visualViewport!.height),
      composer: box(".composer"),
      textarea: box(".composer textarea"),
      footer: box(".composer-footer"),
      metrics: box(".composer-metrics"),
      attachments: box(".composer-attachments"),
    };
  });
}

async function addAttachments(page: Page, count: number) {
  await page.evaluate((total) => {
    const strip = document.createElement("div");
    strip.className = "composer-attachments";
    strip.innerHTML = Array.from(
      { length: total },
      () =>
        '<div class="attachment-card composer-attachment"><span class="attachment-info"><b class="attachment-name">IMG_14169.jpg</b><span class="attachment-meta">JPG · 89.3 KB</span></span></div>',
    ).join("");
    // The strip belongs to the composer area, above the box.
    document.querySelector(".composer")?.before(strip);
  }, count);
}

const KEYBOARD_HEIGHTS = [600, 500, 420, 380, 320];

test("the footer status row stays visible above a soft keyboard", async ({
  browser,
}) => {
  const context = await browser.newContext({
    ...devices["Pixel 5"],
    viewport: { width: 390, height: 844 },
  });
  const page = await context.newPage();
  try {
    await mockHost(page, []);
    await page.goto("/?session=session-1");
    await expect(page.locator(".composer-metrics")).toBeVisible();
    await page.locator(".composer textarea").focus();

    for (const visible of KEYBOARD_HEIGHTS) {
      await shrink(page, visible);
      const measured = await boxes(page);
      // The readout row is the last thing in the stack, so it used to be the
      // first casualty: the box shrank, `overflow: hidden` clipped its last
      // child, and the row was painted below the keyboard.
      expect(measured.metrics, `metrics at ${visible}`).not.toBeNull();
      expect(
        measured.metrics!.bottom,
        `metrics bottom at ${visible}`,
      ).toBeLessThanOrEqual(measured.visible);
      expect(
        measured.metrics!.top,
        `metrics top at ${visible}`,
      ).toBeGreaterThanOrEqual(0);
      expect(
        measured.metrics!.height,
        `metrics height at ${visible}`,
      ).toBeGreaterThan(8);
      // It keeps a real gap to the keyboard edge instead of sitting on it.
      expect(
        measured.visible - measured.metrics!.bottom,
        `gap under the readout at ${visible}`,
      ).toBeGreaterThanOrEqual(8);
    }
  } finally {
    await context.close();
  }
});

test("a long draft keeps the attachment strip readable", async ({
  browser,
}) => {
  const context = await browser.newContext({
    ...devices["Pixel 5"],
    viewport: { width: 390, height: 844 },
  });
  const page = await context.newPage();
  try {
    await mockHost(page, []);
    await page.goto("/?session=session-1");
    await expect(page.locator(".composer-metrics")).toBeVisible();
    await addAttachments(page, 3);
    await page.locator(".composer textarea").focus();
    await page.keyboard.insertText(
      Array.from(
        { length: 12 },
        (_, index) => `line ${index} of a long draft that wraps`,
      ).join("\n"),
    );

    for (const visible of [844, 500, 380, 320]) {
      await shrink(page, visible);
      const measured = await boxes(page);
      // Uploads used to share one bounded stack with the draft and lose: the
      // strip collapsed to 8px and then to nothing.
      expect(
        measured.attachments!.height,
        `visible attachment strip at ${visible}`,
      ).toBeGreaterThanOrEqual(40);
      // A full card, so the remove affordance is reachable.
      expect(
        measured.attachments!.bottom,
        `strip bottom at ${visible}`,
      ).toBeLessThanOrEqual(measured.visible);
      // The strip is above the draft box, never behind it.
      expect(
        measured.attachments!.bottom,
        `strip above the draft at ${visible}`,
      ).toBeLessThanOrEqual(measured.textarea!.top);
      // And the readout row still shows with the strip present.
      expect(
        measured.metrics!.bottom,
        `metrics with uploads at ${visible}`,
      ).toBeLessThanOrEqual(measured.visible);
    }
  } finally {
    await context.close();
  }
});
