/* Regression tests for the rpi-voice-input Web plugin:
 * 1. Space hold >300ms records without ever inserting a space; <=300ms types a space.
 * 2. Recording, STT and polish timers update every 0.1s in the toast and button label.
 * 3. Recording has no max-duration cutoff (keeps recording past 60s until release).
 * 4. Touch taps on mic/polish buttons leave no hover/active/focus/rpi-touch-press residue.
 */
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { expect, test, type Page } from "@playwright/test";

const sessionId = "voice-session";
const capabilities = {
  protocol: "rpi",
  version: "9.9.9",
  piCompatibilityTarget: "1.2.0",
  supportedCommands: [
    "get_state",
    "get_messages",
    "get_history",
    "prompt",
    "set_model",
    "set_thinking_level",
  ],
  supportedActions: ["projects", "create_project"],
  parityComplete: false,
  webExtensions: [
    {
      name: "rpi-voice-input",
      version: "0.1.0-voice.1",
      ui: "/extensions/rpi-voice-input/voice-input.js",
      apiPrefix: "/api/v1/extensions/rpi-voice-input",
    },
  ],
};
const session = {
  sessionId,
  projectId: "project-a",
  title: "Voice input regression",
  status: "ready",
  createdAt: 1_800_000_000_000,
  updatedAt: 1_800_000_000_000,
};

const builtBundle = readFileSync(
  resolve(
    process.cwd(),
    "../../rpi-voice-input/web-assets/rpi_voice_input/ui/voice-input.js",
  ),
  "utf8",
);

async function mockHost(page: Page) {
  await page.route("**/api/v1/**", (route) => {
    const { pathname } = new URL(route.request().url());
    const response = (data: unknown, command = "mock") => ({
      type: "response",
      command,
      success: true,
      data,
    });
    if (pathname.startsWith("/api/v1/extensions/rpi-voice-input/api/")) {
      if (pathname.endsWith("/config")) {
        return route.fulfill({
          json: {
            ok: true,
            config: {
              stt: {
                baseUrl: "http://127.0.0.1:1/v1",
                model: "whisper-1",
                hasApiKey: true,
                headers: {},
              },
              polish: {
                baseUrl: "http://127.0.0.1:1/v1",
                model: "qwen-plus",
                hasApiKey: true,
                headers: {},
              },
              language: "zh",
              polishPrompt: "polish",
              presets: [],
              configPath: "/tmp/voice-input.json",
            },
          },
        });
      }
      if (pathname.endsWith("/stt")) {
        return route.fulfill({ json: { ok: true, text: "识别的文字" } });
      }
      if (pathname.endsWith("/polish")) {
        return route.fulfill({ json: { ok: true, text: "润色后的文字" } });
      }
      return route.fulfill({ json: { ok: true } });
    }
    if (pathname === "/api/v1/projects")
      return route.fulfill({
        json: {
          projects: [
            { id: "project-a", name: "task", path: "/workspace/task" },
          ],
          defaultProjectId: "project-a",
        },
      });
    if (pathname === "/api/v1/auth")
      return route.fulfill({ json: { required: false, authenticated: true } });
    if (pathname === "/api/v1/capabilities")
      return route.fulfill({ json: capabilities });
    if (pathname === "/api/v1/sessions")
      return route.fulfill({ json: { sessions: [session] } });
    if (pathname === `/api/v1/sessions/${sessionId}/open`)
      return route.fulfill({ json: session });
    if (pathname === `/api/v1/sessions/${sessionId}/snapshot`)
      return route.fulfill({
        json: {
          sessionId,
          messages: [],
          events: [],
          lastSeq: 0,
          leafId: null,
          pendingResume: false,
        },
      });
    if (pathname === `/api/v1/sessions/${sessionId}/events`)
      return route.fulfill({
        status: 200,
        contentType: "text/event-stream",
        body: 'event: ready\ndata: {"type":"ready"}\n\n',
      });
    if (pathname === `/api/v1/sessions/${sessionId}/commands`) {
      const body = route.request().postDataJSON() as { type?: string };
      if (body.type === "get_state")
        return route.fulfill({
          json: response({ modelId: "m", provider: "p" }, body.type),
        });
      if (body.type === "get_history")
        return route.fulfill({
          json: response(
            { records: [], total: 0, hasMore: false, openOperations: [] },
            body.type,
          ),
        });
      if (body.type === "get_queue")
        return route.fulfill({
          json: response({ items: [], count: 0 }, body.type),
        });
      return route.fulfill({ json: response({}, body.type) });
    }
    return route.fulfill({ json: response({}) });
  });

  await page.route("**/extensions/rpi-voice-input/voice-input.js", (route) =>
    route.fulfill({
      status: 200,
      contentType: "text/javascript; charset=utf-8",
      body: builtBundle,
    }),
  );
}

test.describe("rpi-voice-input core behaviors", () => {
  test.beforeEach(async ({ page }) => {
    await page.addInitScript(() => {
      localStorage.setItem("rpi-web-language", "zh");
      class MockMediaStreamTrack {
        stop() {}
      }
      class MockMediaStream {
        getTracks() {
          return [new MockMediaStreamTrack()];
        }
      }
      class MockMediaRecorder {
        static isTypeSupported() {
          return true;
        }
        state = "inactive";
        mimeType = "audio/webm";
        ondataavailable: ((ev: { data: Blob }) => void) | null = null;
        onerror: ((ev: unknown) => void) | null = null;
        onstop: (() => void) | null = null;
        constructor(_stream: unknown, _opts?: unknown) {}
        start(_timeslice?: number) {
          this.state = "recording";
        }
        requestData() {
          this.ondataavailable?.({
            data: new Blob([new Uint8Array(8192)]),
          });
        }
        stop() {
          this.state = "inactive";
          this.requestData();
          queueMicrotask(() => this.onstop?.());
        }
      }
      Object.defineProperty(navigator, "mediaDevices", {
        value: {
          getUserMedia: async () => new MockMediaStream(),
        },
        configurable: true,
      });
      (window as unknown as { MediaRecorder: unknown }).MediaRecorder =
        MockMediaRecorder;
    });
  });

  test("Space short press <=300ms types native space; long press >300ms records without spaces and never cuts off at 60s", async ({
    page,
    browserName,
  }) => {
    test.skip(browserName !== "chromium", "chromium-only");
    await mockHost(page);
    await page.goto(`/?session=${sessionId}`);
    await page.locator(".composer .vi-mic").waitFor({ state: "visible" });

    const composer = page.locator(".composer textarea").first();
    await composer.click();
    await composer.fill("你好");

    // Short press (120ms): native space appears, recording never starts.
    await page.keyboard.down("Space");
    await page.waitForTimeout(120);
    await page.keyboard.up("Space");
    await expect(composer).toHaveValue("你好 ");
    await expect(page.locator(".vi-mic")).not.toHaveClass(/is-recording/);

    // Long press (>300ms): the single space typed at keydown is stripped,
    // recording starts, and OS key-repeat never appends spaces.
    // Measure from `is-recording` (mic opened + recorder.start() resolved),
    // NOT from keydown (which spends ~300ms in holdTimer before recording).
    await page.keyboard.down("Space");
    await expect(page.locator(".vi-mic")).toHaveClass(/is-recording/, {
      timeout: 5000,
    });
    const recStart = Date.now();
    for (let i = 0; i < 5; i++) {
      await page.keyboard.down("Space");
      await page.waitForTimeout(30);
    }
    const remaining = Math.max(0, 600 - (Date.now() - recStart));
    await page.waitForTimeout(remaining);
    await page.keyboard.up("Space");
    await expect(composer).toHaveValue("你好 识别的文字");

    // Long recording (>60s) must NOT auto-stop. Mock Date.now inside the page
    // to advance virtual elapsed time without relying on wall-clock sleeps for
    // long durations; keep waits on real intervals via a separate wall clock.
    await composer.evaluate((el: HTMLTextAreaElement) => {
      el.value = "";
      el.setSelectionRange(0, 0);
      el.dispatchEvent(new Event("input", { bubbles: true }));
    });
    await composer.focus();
    await page.evaluate(() => {
      const realNow = Date.now.bind(Date);
      let offset = 0;
      Date.now = () => realNow() + offset;
      (
        window as unknown as { __advanceNow: (ms: number) => void }
      ).__advanceNow = (ms: number) => {
        offset += ms;
      };
    });
    await page.keyboard.down("Space");
    // Trigger 300ms hold timer (wall-clock timer uses monotonic clock, unaffected by Date.now).
    await page.waitForTimeout(350);
    await expect(page.locator(".vi-mic")).toHaveClass(/is-recording/);
    // Advance virtual recording time past the old 60s cutoff and let the 0.1s
    // interval repaint the elapsed label.
    await page.evaluate(() =>
      (
        window as unknown as { __advanceNow: (ms: number) => void }
      ).__advanceNow(61_000),
    );
    await expect(page.locator(".vi-mic .vi-label")).toHaveText(
      /录音中 61\.\ds/,
      { timeout: 3000 },
    );
    await expect(page.locator(".vi-mic")).toHaveClass(/is-recording/);

    await page.keyboard.up("Space");
    await expect(page.locator(".vi-mic")).not.toHaveClass(/is-recording/);
  });

  test("recording, STT and polish timers tick every 0.1s in toast and labels", async ({
    page,
    browserName,
  }) => {
    test.skip(browserName !== "chromium", "chromium-only");
    await mockHost(page);
    await page.route("**/api/v1/extensions/rpi-voice-input/api/stt", (route) =>
      route.fulfill({ json: { ok: true, text: "延迟识别" } }),
    );
    await page.route(
      "**/api/v1/extensions/rpi-voice-input/api/polish",
      (route) => route.fulfill({ json: { ok: true, text: "延迟润色" } }),
    );
    await page.goto(`/?session=${sessionId}`);
    await page.locator(".composer .vi-mic").waitFor({ state: "visible" });

    // Helper: sample a timer text over `durationMs` real ms and assert that the
    // observed displayed decimals advance in exact 0.1s steps (no 0.5s jumps).
    const assertTenthSecondTicks = async (
      selector: string,
      durationMs: number,
    ) => {
      const steps = await page.evaluate(
        ({ sel, duration }) =>
          new Promise<number[]>((resolve) => {
            const values: number[] = [];
            const read = () => {
              const el = document.querySelector(sel);
              const m = el?.textContent?.match(/(\d+\.\d)s/);
              if (m) {
                const v = parseFloat(m[1]);
                if (values.at(-1) !== v) values.push(v);
              }
            };
            read();
            const interval = window.setInterval(read, 20);
            window.setTimeout(() => {
              window.clearInterval(interval);
              read();
              resolve(values);
            }, duration);
          }),
        { sel: selector, duration: durationMs },
      );
      expect(
        steps.length,
        `${selector} must tick multiple times`,
      ).toBeGreaterThanOrEqual(3);
      const deltas = steps.slice(1).map((v, i) => +(v - steps[i]).toFixed(2));
      for (const d of deltas) {
        expect(
          d,
          `${selector} ticks must step by 0.1s, got steps ${steps.join(",")}`,
        ).toBeCloseTo(0.1, 1);
      }
    };

    const composer = page.locator(".composer textarea").first();
    await page.evaluate(() => {
      const origFetch = window.fetch.bind(window);
      (
        window as unknown as {
          __pendingResponses: Array<() => void>;
        }
      ).__pendingResponses = [];
      window.fetch = ((input: RequestInfo | URL, init?: RequestInit) => {
        const url = String(input);
        if (url.endsWith("/api/stt") || url.endsWith("/api/polish")) {
          return new Promise<Response>((resolve, reject) => {
            (
              window as unknown as {
                __pendingResponses: Array<() => void>;
              }
            ).__pendingResponses.push(() => {
              origFetch(input, init).then(resolve).catch(reject);
            });
          });
        }
        return origFetch(input, init);
      }) as typeof window.fetch;
    });
    const flushPending = () =>
      page.evaluate(() => {
        (
          window as unknown as { __pendingResponses: Array<() => void> }
        ).__pendingResponses
          .splice(0)
          .forEach((fn) => fn());
      });

    // 1) Polish timer (toast + polish button label).
    await composer.fill("原始提示词");
    await page.locator(".vi-polish").click();
    await expect(page.locator(".vi-toast")).toContainText(/正在润色 \d+\.\ds/);
    await assertTenthSecondTicks(".vi-toast", 520);
    await expect(page.locator(".vi-polish .vi-label")).toContainText(
      /润色中 \d+\.\ds/,
    );
    await flushPending();
    await expect(composer).toHaveValue("延迟润色");

    // 2) Recording timer (toast + mic button label).
    await composer.evaluate((el: HTMLTextAreaElement) => {
      el.value = "";
      el.dispatchEvent(new Event("input", { bubbles: true }));
    });
    await page.locator(".vi-mic").dispatchEvent("pointerdown", {
      pointerId: 1,
      pointerType: "mouse",
      buttons: 1,
    });
    await expect(page.locator(".vi-mic")).toHaveClass(/is-recording/);
    await assertTenthSecondTicks(".vi-toast", 520);
    await expect(page.locator(".vi-mic .vi-label")).toContainText(
      /录音中 \d+\.\ds/,
    );

    // 3) STT timer (toast + mic button label).
    await page.locator(".vi-mic").dispatchEvent("pointerup", {
      pointerId: 1,
      pointerType: "mouse",
      buttons: 0,
    });
    await expect(page.locator(".vi-toast")).toContainText(
      /正在识别语音 \d+\.\ds/,
    );
    await assertTenthSecondTicks(".vi-toast", 520);
    await expect(page.locator(".vi-mic .vi-label")).toContainText(
      /识别中 \d+\.\ds/,
    );
    await flushPending();
    await expect(composer).toHaveValue("延迟识别");
  });

  test("Space long-press removes only the inserted space, never adjacent spaces or selected text", async ({
    page,
    browserName,
  }) => {
    test.skip(browserName !== "chromium", "chromium-only");
    await mockHost(page);
    await page.goto(`/?session=${sessionId}`);
    await page.locator(".composer .vi-mic").waitFor({ state: "visible" });
    const composer = page.locator(".composer textarea").first();

    // Case A: pre-existing trailing spaces before caret. Starting from
    // "abc" + 2 spaces and long-pressing Space must return to EXACTLY the
    // original 2 spaces (remove only the newly typed 3rd space, not both).
    const originalA = "abc" + " ".repeat(2);
    await composer.fill(originalA);
    await composer.evaluate((el: HTMLTextAreaElement) => {
      el.focus();
      el.setSelectionRange(el.value.length, el.value.length);
    });
    await page.keyboard.down("Space");
    await page.waitForTimeout(360);
    await expect(page.locator(".vi-mic")).toHaveClass(/is-recording/);
    await page.keyboard.up("Space");
    await expect(composer).toHaveValue(originalA);

    // Wait for transcription to finish and land in composer, then Case B.
    await expect(page.locator(".vi-mic")).not.toHaveClass(/is-recording/);
    await page.waitForTimeout(200);

    // Case B: replacing a selected range restores the original selected text.
    await composer.fill("hello world");
    await composer.evaluate((el: HTMLTextAreaElement) => {
      el.focus();
      el.setSelectionRange(6, 11); // select "world"
    });
    await page.keyboard.down("Space");
    await page.waitForTimeout(360);
    await expect(page.locator(".vi-mic")).toHaveClass(/is-recording/);
    await page.keyboard.up("Space");
    await expect
      .poll(async () => {
        const v = await composer.inputValue();
        return v
          .replace(/识别的文字/g, "")
          .replace(/\s+/g, " ")
          .trim();
      })
      .toBe("hello world");
  });

  test("Space focused on a non-editable button is left alone (accessibility)", async ({
    page,
    browserName,
  }) => {
    test.skip(browserName !== "chromium", "chromium-only");
    await mockHost(page);
    await page.goto(`/?session=${sessionId}`);
    await page.locator(".composer .vi-settings-btn").waitFor({
      state: "visible",
    });
    await page.locator(".vi-polish").focus();
    await page.keyboard.down("Space");
    await page.waitForTimeout(350);
    await expect(page.locator(".vi-mic")).not.toHaveClass(/is-recording/);
    await page.keyboard.up("Space");
  });
});

test.describe("mobile touch tap residue", () => {
  test.use({
    viewport: { width: 390, height: 844 },
    hasTouch: true,
    isMobile: true,
  });

  test("tapping mic and polish leaves no hover/active/focus/rpi-touch-press residue", async ({
    page,
    browserName,
  }) => {
    test.skip(browserName !== "chromium", "chromium CDP pseudo-state test");
    await page.addInitScript(() => {
      localStorage.setItem("rpi-web-language", "zh");
      class MockMediaStreamTrack {
        stop() {}
      }
      class MockMediaStream {
        getTracks() {
          return [new MockMediaStreamTrack()];
        }
      }
      class MockMediaRecorder {
        static isTypeSupported() {
          return true;
        }
        state = "inactive";
        mimeType = "audio/webm";
        ondataavailable: ((ev: { data: Blob }) => void) | null = null;
        onerror: ((ev: unknown) => void) | null = null;
        onstop: (() => void) | null = null;
        constructor(_stream: unknown, _opts?: unknown) {}
        start() {
          this.state = "recording";
        }
        requestData() {
          this.ondataavailable?.({
            data: new Blob([new Uint8Array(8192)]),
          });
        }
        stop() {
          this.state = "inactive";
          this.requestData();
          queueMicrotask(() => this.onstop?.());
        }
      }
      Object.defineProperty(navigator, "mediaDevices", {
        value: { getUserMedia: async () => new MockMediaStream() },
        configurable: true,
      });
      (window as unknown as { MediaRecorder: unknown }).MediaRecorder =
        MockMediaRecorder;
    });
    await mockHost(page);
    await page.goto(`/?session=${sessionId}`);
    await expect(page.locator(".vi-mic")).toBeVisible();

    const measure = async (selector: string) =>
      page.locator(selector).evaluate((el) => {
        const s = getComputedStyle(el);
        return {
          background: s.backgroundColor,
          opacity: s.opacity,
          tapHighlight: s.webkitTapHighlightColor,
          focused: document.activeElement === el,
          hasTouchClass: el.classList.contains("rpi-touch-press"),
        };
      });

    const micIdle = await measure(".vi-mic");
    expect(micIdle.tapHighlight).toBe("rgba(0, 0, 0, 0)");

    const cdp = await page.context().newCDPSession(page);
    await cdp.send("DOM.enable");
    await cdp.send("CSS.enable");
    const doc = await cdp.send("DOM.getDocument", { depth: -1 });

    // Polish button: tap -> residue must fully clear to idle transparent look.
    const polishNode = await cdp.send("DOM.querySelector", {
      nodeId: doc.root.nodeId,
      selector: ".vi-polish",
    });
    await cdp.send("CSS.forcePseudoState", {
      nodeId: polishNode.nodeId,
      forcedPseudoClasses: ["hover", "active"],
    });
    await page.locator(".vi-polish").tap();
    await page.waitForTimeout(250);
    await cdp.send("CSS.forcePseudoState", {
      nodeId: polishNode.nodeId,
      forcedPseudoClasses: [],
    });
    await page.waitForTimeout(120);
    const polishAfter = await measure(".vi-polish");
    expect(polishAfter.focused).toBe(false);
    expect(polishAfter.hasTouchClass).toBe(false);
    expect(polishAfter.opacity).toBe("1");

    // Mic button: touch press -> release -> after STT returns to idle,
    // no :hover / :focus / :active background remains.
    const micNode = await cdp.send("DOM.querySelector", {
      nodeId: doc.root.nodeId,
      selector: ".vi-mic",
    });
    await cdp.send("CSS.forcePseudoState", {
      nodeId: micNode.nodeId,
      forcedPseudoClasses: ["hover"],
    });
    await page.evaluate(() => {
      const el = document.querySelector(".vi-mic")!;
      const rect = el.getBoundingClientRect();
      const x = rect.left + rect.width / 2;
      const y = rect.top + rect.height / 2;
      const opts = {
        bubbles: true,
        pointerType: "touch",
        pointerId: 77,
        clientX: x,
        clientY: y,
        buttons: 1,
      };
      el.dispatchEvent(new PointerEvent("pointerdown", opts));
    });
    await expect(page.locator(".vi-mic")).toHaveClass(/is-recording/);
    await page.evaluate(() => {
      const el = document.querySelector(".vi-mic")!;
      const rect = el.getBoundingClientRect();
      el.dispatchEvent(
        new PointerEvent("pointerup", {
          bubbles: true,
          pointerType: "touch",
          pointerId: 77,
          clientX: rect.left + rect.width / 2,
          clientY: rect.top + rect.height / 2,
          buttons: 0,
        }),
      );
    });
    await page.waitForTimeout(300);
    await cdp.send("CSS.forcePseudoState", {
      nodeId: micNode.nodeId,
      forcedPseudoClasses: [],
    });
    await page.waitForTimeout(120);
    const micAfter = await measure(".vi-mic");
    expect(micAfter.focused).toBe(false);
    expect(micAfter.hasTouchClass).toBe(false);
    expect(micAfter.background).toBe(micIdle.background);
    await expect(page.locator(".vi-mic")).toHaveCSS("opacity", "1");
    await cdp.detach();
  });
});
