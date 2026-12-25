/**
 * rpi-voice-input — Web UI plugin for rpi-web.
 *
 * Mounted automatically when the `rpi-voice-input` extension is installed.
 *
 * - Hold Space (desktop) or hold the mic button (mobile / mouse) to record;
 *   release to transcribe and insert at the current caret.
 * - Survives the permission-dialog race: if `getUserMedia()` resolves after the
 *   user already released their finger/key (typical on the first permission
 *   prompt), the stream is immediately closed and a clear toast asks them to
 *   press and hold again — never leaving an orphaned recording running.
 * - Self-contained toast feedback (no reliance on the chat `note` row list) and
 *   dual-path composer insertion (host bridge + native React value setter).
 */

const API = "/api/v1/extensions/rpi-voice-input/api";
// Space push-to-talk threshold: <= HOLD_MS keeps native space input, > HOLD_MS starts recording.
const HOLD_MS = 300;
const MIN_RECORD_MS = 450;
// No client-side max recording duration: self-hosted ASR has no duration cap, so
// recording continues until the user releases Space or the mic button.
const TIMER_TICK_MS = 100;
const REQUEST_TIMEOUT_MS = 0; // 0 = no client-side timeout on long recordings' STT / polish calls

function formatElapsedSeconds(ms: number): string {
  return (Math.max(0, ms) / 1000).toFixed(1);
}

function isComposingEvent(e: KeyboardEvent): boolean {
  return e.isComposing || e.keyCode === 229;
}

function isSpaceEditableTarget(target: EventTarget | null): boolean {
  if (!(target instanceof HTMLElement)) return false;
  if (target.isContentEditable) return true;
  if (target instanceof HTMLTextAreaElement)
    return !target.readOnly && !target.disabled;
  if (target instanceof HTMLInputElement) {
    if (target.disabled || target.readOnly) return false;
    return [
      "text",
      "search",
      "url",
      "tel",
      "password",
      "email",
      "number",
    ].includes(target.type);
  }
  return target.getAttribute("role") === "textbox";
}

function isInteractiveSpaceTarget(target: EventTarget | null): boolean {
  if (!(target instanceof HTMLElement)) return false;
  if (isSpaceEditableTarget(target)) return false;
  if (
    target.closest(
      '[role="button"], [role="menuitem"], [role="option"], a[href], summary',
    )
  )
    return true;
  return (
    target instanceof HTMLButtonElement || target instanceof HTMLSelectElement
  );
}

interface ComposerHost {
  getElement: () => HTMLTextAreaElement | null;
  getDraft: () => string;
  setDraft: (value: string) => void;
  isDisabled: () => boolean;
  isMobile: () => boolean;
  note: (message: string) => void;
}

interface VoiceInputHost {
  register: (composer: ComposerHost) => () => void;
}

interface PublicConfig {
  stt: EndpointPublic;
  polish: EndpointPublic;
  language: string;
  polishPrompt: string;
  presets: Array<{ id: string; label: string; baseUrl: string; model: string }>;
  configPath: string;
}

interface EndpointPublic {
  baseUrl: string;
  model: string;
  hasApiKey: boolean;
  headers: Record<string, string>;
}

declare global {
  interface Window {
    __RPI_VOICE_INPUT__?: VoiceInputHost;
  }
}

function tr(zh: string, en: string): string {
  const lang = (
    document.documentElement.lang ||
    navigator.language ||
    ""
  ).toLowerCase();
  return lang.startsWith("zh") ? zh : en;
}

async function apiRequest<T>(path: string, body?: unknown): Promise<T> {
  const headers: Record<string, string> = { "x-rpi-web": "1" };
  if (body !== undefined) headers["Content-Type"] = "application/json";
  // Long recordings are allowed to transcribe for as long as the backend needs.
  const controller = new AbortController();
  const timer =
    REQUEST_TIMEOUT_MS > 0
      ? window.setTimeout(() => controller.abort(), REQUEST_TIMEOUT_MS)
      : null;
  try {
    const response = await fetch(`${API}${path}`, {
      method: body === undefined ? "GET" : "POST",
      headers,
      body: body === undefined ? undefined : JSON.stringify(body),
      credentials: "same-origin",
      signal: controller.signal,
    });
    let data: Record<string, unknown> = {};
    try {
      data = (await response.json()) as Record<string, unknown>;
    } catch {
      throw new Error(
        tr(
          `服务器响应异常（HTTP ${response.status}）`,
          `Server error (HTTP ${response.status})`,
        ),
      );
    }
    if (!response.ok || data.ok === false) {
      throw new Error(String(data.error || `HTTP ${response.status}`));
    }
    return data as T;
  } finally {
    if (timer !== null) window.clearTimeout(timer);
  }
}

function blobToBase64(blob: Blob): Promise<string> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => {
      const result = String(reader.result || "");
      const comma = result.indexOf(",");
      resolve(comma >= 0 ? result.slice(comma + 1) : result);
    };
    reader.onerror = () => reject(new Error("could not read recording"));
    reader.readAsDataURL(blob);
  });
}

/** Retries microphone constraints for Android WebView / Droitong containers that
 * cannot open WebRTC hardware audio processing (NotReadableError: Could not start
 * audio source). Turning off echoCancellation/noiseSuppression/autoGainControl
 * keeps Chromium from switching into MODE_IN_COMMUNICATION. */
function isRetryableCaptureError(error: unknown): boolean {
  const name = (error as { name?: string } | null)?.name || "";
  const msg = String(
    (error as { message?: string } | null)?.message || error || "",
  );
  if (
    name === "NotAllowedError" ||
    name === "PermissionDeniedError" ||
    name === "SecurityError"
  )
    return false;
  return (
    name === "NotReadableError" ||
    name === "AbortError" ||
    name === "OverconstrainedError" ||
    /could not start audio source/i.test(msg)
  );
}

async function openMicStream(): Promise<MediaStream> {
  const attempts: MediaStreamConstraints[] = [
    {
      audio: {
        echoCancellation: true,
        noiseSuppression: true,
        autoGainControl: true,
      },
    },
    {
      audio: {
        echoCancellation: false,
        noiseSuppression: true,
        autoGainControl: true,
      },
    },
    {
      audio: {
        echoCancellation: false,
        noiseSuppression: false,
        autoGainControl: false,
      },
    },
  ];
  let lastError: unknown = null;
  for (const constraints of attempts) {
    try {
      return await navigator.mediaDevices.getUserMedia(constraints);
    } catch (error) {
      lastError = error;
      if (!isRetryableCaptureError(error)) throw error;
    }
  }
  throw lastError;
}

function pickMime(): string {
  const candidates = [
    "audio/webm;codecs=opus",
    "audio/webm",
    "audio/mp4;codecs=mp4a.40.2",
    "audio/mp4",
    "audio/ogg;codecs=opus",
  ];
  for (const mime of candidates) {
    if (
      typeof MediaRecorder !== "undefined" &&
      MediaRecorder.isTypeSupported(mime)
    ) {
      return mime;
    }
  }
  return "";
}

function escapeHtml(text: string): string {
  return text.replace(
    /[&<>"']/g,
    (c) =>
      ({
        "&": "&amp;",
        "<": "&lt;",
        ">": "&gt;",
        '"': "&quot;",
        "'": "&#39;",
      })[c] || c,
  );
}

function createStyles() {
  const style = document.createElement("style");
  style.textContent = `
.composer-options{display:flex;align-items:center;gap:4px;flex-wrap:wrap}
.workspace .composer-options .vi-btn,.vi-btn{display:inline-flex;align-items:center;justify-content:center;gap:5px;min-height:28px;height:28px;padding:0 8px;border:1px solid var(--line,#d9d9e0);border-radius:7px;background:transparent;color:var(--text,var(--muted,#333));font-size:12px;cursor:pointer;user-select:none;-webkit-user-select:none;-webkit-tap-highlight-color:transparent;-webkit-touch-callout:none;touch-action:manipulation;outline:none;transform:none;box-shadow:none;transition:background-color .12s,border-color .12s,color .12s}
.vi-btn:focus,.vi-btn:focus-visible,.workspace .composer-options .vi-btn:focus-visible{outline:none;box-shadow:none}
@media (hover:hover) and (pointer:fine){
  .workspace .composer-options .vi-btn:not(.is-starting):not(.is-recording):not(.is-polishing):hover:not(:disabled){background:var(--hover,var(--surface,#f2f2f6));border-color:var(--blue,#4b7bec);color:var(--text,#333)}
}
/* Touch residue guard (PR #27/#468/#484/#595/#601): WebKit/Android WebView latch
   :hover/:focus/:active after a tap. On coarse/no-hover pointers neutralize all
   pseudo-state paint when the button is NOT actively starting/recording/
   polishing, and clear .rpi-touch-press on release/cancel in JS. */
@media (hover:none),(pointer:coarse){
  .workspace .composer-options .vi-btn:not(.is-starting):not(.is-recording):not(.is-polishing):is(:hover,:active,:focus),
  .vi-btn:not(.is-starting):not(.is-recording):not(.is-polishing):is(:hover,:active,:focus){
    background:transparent;border-color:var(--line,#d9d9e0);color:var(--muted,var(--text,#555));opacity:1;transform:none;filter:none;box-shadow:none;outline:none
  }
}
.vi-btn.rpi-touch-press:not(.is-starting):not(.is-recording):not(.is-polishing),
.workspace .composer-options .vi-btn.rpi-touch-press:not(.is-starting):not(.is-recording):not(.is-polishing):is(:hover,:active,:focus,:focus-visible){
  background:transparent!important;border-color:var(--line,#d9d9e0)!important;color:var(--muted,var(--text,#555))!important;opacity:1!important;transform:none!important;filter:none!important;box-shadow:none!important;outline:none!important
}
.workspace .composer-options .vi-btn.is-starting,.vi-btn.is-starting,.vi-btn.is-starting:is(:hover,:active,:focus){border-color:#e6a23c;background:rgba(230,162,60,.14);color:#d48806;opacity:1;transform:none}
.workspace .composer-options .vi-btn.is-recording,.vi-btn.is-recording,.vi-btn.is-recording:is(:hover,:active,:focus){border-color:#e5484d;background:rgba(229,72,77,.14);color:#e5484d;opacity:1;transform:none}
.workspace .composer-options .vi-btn.is-polishing,.vi-btn.is-polishing,.vi-btn.is-polishing:is(:hover,:active,:focus){border-color:var(--blue,#4b7bec);background:rgba(75,123,236,.14);color:var(--blue,#4b7bec);opacity:.85;transform:none}
.workspace .composer-options .vi-btn.is-busy:not(.is-polishing),.vi-btn.is-busy:not(.is-polishing){opacity:.78}
.workspace .composer-options .vi-btn:disabled,.vi-btn:disabled{opacity:.45;cursor:not-allowed}
.vi-btn .vi-label{font-variant-numeric:tabular-nums;font-feature-settings:"tnum";white-space:nowrap}
.vi-btn .vi-dot{width:8px;height:8px;border-radius:50%;background:var(--text,#555);flex:none}
.vi-btn.is-starting .vi-dot{background:#e6a23c;animation:vi-pulse 1s infinite}
.vi-btn.is-recording .vi-dot{background:#e5484d;animation:vi-pulse 1s infinite}
.vi-btn svg{width:14px;height:14px;flex:none}
@keyframes vi-pulse{0%,100%{opacity:1;transform:scale(1)}50%{opacity:.35;transform:scale(1.35)}}
.vi-toast{position:fixed;top:14px;left:50%;transform:translateX(-50%);z-index:100000;max-width:min(92vw,520px);padding:10px 16px;border-radius:10px;background:rgba(24,24,28,.94);color:#fff;font-size:13px;line-height:1.45;box-shadow:0 8px 28px rgba(0,0,0,.28);text-align:center;pointer-events:none;opacity:0;transition:opacity .16s;white-space:pre-wrap;word-break:break-word}
.vi-toast.is-visible{opacity:1}
.vi-toast.vi-error{background:rgba(185,28,28,.96)}
.vi-toast.vi-recording{background:rgba(185,28,28,.94)}
.vi-toast.vi-ok{background:rgba(24,120,68,.95)}
.vi-settings{position:fixed;inset:0;z-index:2000;display:flex;align-items:center;justify-content:center;background:rgba(0,0,0,.45);padding:16px}
.vi-settings-card{width:min(560px,100%);max-height:88vh;overflow:auto;background:var(--bg,#fff);color:var(--text,#222);border:1px solid var(--line,#ddd);border-radius:14px;padding:20px;box-shadow:0 18px 60px rgba(0,0,0,.3)}
.vi-settings-head{display:flex;align-items:center;justify-content:space-between;margin-bottom:14px}
.vi-settings-head h3{margin:0;font-size:16px}
.vi-settings-section{border:1px solid var(--line,#e3e3e8);border-radius:10px;padding:12px;margin-bottom:12px}
.vi-settings-section h4{margin:0 0 10px;font-size:13px}
.vi-row{display:flex;flex-direction:column;gap:4px;margin-bottom:9px}
.vi-row label{font-size:11px;color:var(--text-muted,#777)}
.vi-row input,.vi-row select,.vi-row textarea{width:100%;box-sizing:border-box;padding:6px 8px;border:1px solid var(--line,#d8d8e0);border-radius:6px;background:var(--bg,#fff);color:var(--text,#222);font-size:12px;font-family:inherit}
.vi-row textarea{min-height:74px;resize:vertical}
.vi-actions{display:flex;justify-content:flex-end;gap:8px;margin-top:14px}
.vi-error{color:#e5484d;font-size:12px;min-height:16px}
.vi-note{color:var(--text-muted,#777);font-size:11px;margin-top:6px;line-height:1.5}
`;
  document.head.appendChild(style);
}

const MIC_ICON = `<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M12 2a3 3 0 0 0-3 3v7a3 3 0 0 0 6 0V5a3 3 0 0 0-3-3Z"/><path d="M19 10v2a7 7 0 0 1-14 0v-2"/><line x1="12" y1="19" x2="12" y2="22"/></svg>`;
const POLISH_ICON = `<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="m12 3 1.9 5.1L19 10l-5.1 1.9L12 17l-1.9-5.1L5 10l5.1-1.9L12 3Z"/><path d="m19 16 .8 2.2L22 19l-2.2.8L19 22l-.8-2.2L16 19l2.2-.8L19 16Z"/></svg>`;

type Phase = "idle" | "starting" | "recording" | "transcribing" | "polishing";
type HoldSource = "pointer" | "key";

type TimerPurpose = "starting" | "recording" | "transcribing" | "polishing";

class VoiceInputPlugin {
  private host: ComposerHost | null = null;
  private micBtn: HTMLButtonElement | null = null;
  private polishBtn: HTMLButtonElement | null = null;
  private settingsBtn: HTMLButtonElement | null = null;
  private composer: HTMLElement | null = null;
  private phase: Phase = "idle";
  private attempt = 0;
  private pointerHeld = false;
  private spaceHeld = false;
  private holdTriggered = false;
  private holdTarget: EventTarget | null = null;
  private spaceWasInserted = false;
  private spaceInputBeforeStart: number | null = null;
  private spaceInputReplacedEnd: number | null = null;
  private spaceOriginalSelectedText = "";
  private holdTimer: number | null = null;
  private stageTicker: number | null = null;
  private stageStartedAt = 0;
  private toastStage: TimerPurpose | null = null;
  private recorder: MediaRecorder | null = null;
  private stream: MediaStream | null = null;
  private chunks: Blob[] = [];
  private recordStartedAt = 0;
  private toastEl: HTMLDivElement | null = null;
  private toastTimer: number | null = null;
  private config: PublicConfig | null = null;

  constructor() {
    createStyles();
    window.__RPI_VOICE_INPUT__ = { register: (host) => this.attach(host) };
    void this.loadConfig();
    this.observe();
    window.addEventListener("keydown", this.onKeyDown, true);
    window.addEventListener("keyup", this.onKeyUp, true);
    // Fallback in case the composer intercepts `input` from a space key before
    // default action or on keypress/beforeinput: block those only for long-press.
    window.addEventListener("beforeinput", this.onBeforeInput, true);
    window.addEventListener("keypress", this.onKeyPress, true);
    window.addEventListener("blur", this.onWindowBlur);
    document.addEventListener("visibilitychange", this.onVisibilityChange);
  }

  private stageToastText(stage: TimerPurpose): string {
    const secs = formatElapsedSeconds(Date.now() - this.stageStartedAt);
    switch (stage) {
      case "starting":
        return tr(`● 正在开启麦克风 ${secs}s`, `● Opening microphone ${secs}s`);
      case "recording":
        return tr(
          `● 正在录音 ${secs}s（松开结束）`,
          `● Recording ${secs}s (release to finish)`,
        );
      case "transcribing":
        return tr(`● 正在识别语音 ${secs}s`, `● Transcribing ${secs}s`);
      case "polishing":
        return tr(`● 正在润色 ${secs}s`, `● Polishing ${secs}s`);
    }
  }

  private updateStageToast() {
    if (!this.toastStage) return;
    if (this.toastEl) {
      const text = this.stageToastText(this.toastStage);
      if (this.toastEl.textContent !== text) this.toastEl.textContent = text;
    }
    const elapsed = formatElapsedSeconds(Date.now() - this.stageStartedAt);
    const setLabel = (btn: HTMLButtonElement | null, text: string) => {
      const label = btn?.querySelector(".vi-label");
      if (label && label.textContent !== text) label.textContent = text;
    };
    switch (this.toastStage) {
      case "starting":
        if (this.phase === "starting") {
          setLabel(this.micBtn, tr(`开启中 ${elapsed}s`, `Open ${elapsed}s`));
        }
        break;
      case "recording":
        if (this.phase === "recording") {
          setLabel(this.micBtn, tr(`录音中 ${elapsed}s`, `Rec ${elapsed}s`));
        }
        break;
      case "transcribing":
        if (this.phase === "transcribing") {
          setLabel(this.micBtn, tr(`识别中 ${elapsed}s`, `STT ${elapsed}s`));
        }
        break;
      case "polishing":
        if (this.phase === "polishing") {
          setLabel(
            this.polishBtn,
            tr(`润色中 ${elapsed}s`, `Polish ${elapsed}s`),
          );
        }
        break;
    }
  }

  private startStageTimer(stage: TimerPurpose) {
    if (this.stageTicker !== null) window.clearInterval(this.stageTicker);
    this.stageStartedAt = Date.now();
    this.toastStage = stage;
    this.stageTicker = window.setInterval(
      () => this.updateStageToast(),
      TIMER_TICK_MS,
    );
    const kind = stage === "recording" ? "recording" : "info";
    this.notify(this.stageToastText(stage), kind, 0, false, true);
  }

  private stopStageTimer() {
    if (this.stageTicker !== null) {
      window.clearInterval(this.stageTicker);
      this.stageTicker = null;
    }
    this.toastStage = null;
  }

  private notify(
    text: string,
    kind: "info" | "error" | "recording" | "ok" = "info",
    durationMs = 4200,
    alsoChatNote = false,
    keepTimer = false,
  ) {
    if (!this.toastEl) {
      const el = document.createElement("div");
      el.className = "vi-toast";
      el.setAttribute("role", "status");
      el.setAttribute("aria-live", "polite");
      document.body.appendChild(el);
      this.toastEl = el;
    }
    const el = this.toastEl;
    el.textContent = text;
    el.className = `vi-toast is-visible vi-${kind}`;
    if (this.toastTimer !== null) window.clearTimeout(this.toastTimer);
    this.toastTimer = null;
    if (!keepTimer) this.toastStage = null;
    if (durationMs > 0) {
      this.toastTimer = window.setTimeout(() => {
        el.classList.remove("is-visible");
      }, durationMs);
    }
    if (alsoChatNote) {
      try {
        this.host?.note?.(text);
      } catch {
        /* host bridge is best-effort */
      }
    }
  }

  private async loadConfig() {
    try {
      const res = await apiRequest<{ ok: boolean; config?: PublicConfig }>(
        "/config",
      );
      this.config = res.config ?? null;
    } catch {
      /* API may be briefly unavailable; keep defaults. */
    }
  }

  private observe() {
    const scan = () => {
      const textarea =
        document.querySelector<HTMLTextAreaElement>(".composer textarea");
      if (!textarea) {
        this.detachControls();
        return;
      }
      const composer = textarea.closest<HTMLElement>(".composer");
      const options = composer?.querySelector<HTMLElement>(".composer-options");
      if (!composer || !options) return;
      if (this.composer === composer && this.micBtn?.isConnected) return;
      this.detachControls();
      this.composer = composer;
      this.installControls(composer, options);
    };
    new MutationObserver(scan).observe(document.body, {
      childList: true,
      subtree: true,
    });
    scan();
  }

  private attach(host: ComposerHost): () => void {
    this.host = host;
    return () => {
      if (this.host === host) this.host = null;
    };
  }

  /** Clear touch press/focus residue on a plugin button after release. */
  private clearTouchResidue(button: HTMLButtonElement) {
    button.classList.remove("rpi-touch-press");
    if (document.activeElement === button) button.blur();
  }

  private bindTouchResidueGuard(button: HTMLButtonElement) {
    const isTouchLike = (e: Event) =>
      (e instanceof PointerEvent && e.pointerType === "touch") ||
      e.type === "touchstart" ||
      e.type === "touchend" ||
      e.type === "touchcancel";
    button.addEventListener(
      "pointerdown",
      (e) => {
        if (e.pointerType === "touch") button.classList.add("rpi-touch-press");
      },
      true,
    );
    button.addEventListener(
      "touchstart",
      () => button.classList.add("rpi-touch-press"),
      { passive: true, capture: true },
    );
    const release = (e: Event) => {
      // Blur after the browser's synthesized compatibility click/focus settles.
      window.setTimeout(() => this.clearTouchResidue(button), 0);
      window.setTimeout(() => this.clearTouchResidue(button), 80);
      if (isTouchLike(e)) {
        // Never let a touch tap leave focus on the button (Space on a focused
        // button would otherwise trigger native button activation on keyup).
        button.blur();
      }
    };
    button.addEventListener("pointerup", release, true);
    button.addEventListener("pointercancel", release, true);
    button.addEventListener("touchend", release, {
      passive: true,
      capture: true,
    });
    button.addEventListener("touchcancel", release, {
      passive: true,
      capture: true,
    });
    button.addEventListener("click", release, true);
  }

  private detachControls() {
    // Do not abort an in-flight recording just because React re-rendered the
    // toolbar (e.g. draft update while recording); keep state, reattach buttons.
    this.micBtn?.remove();
    this.polishBtn?.remove();
    this.settingsBtn?.remove();
    this.micBtn = this.polishBtn = this.settingsBtn = null;
    this.composer = null;
    this.syncButtonUi();
  }

  private installControls(_composer: HTMLElement, options: HTMLElement) {
    const mic = document.createElement("button");
    mic.type = "button";
    mic.className = "vi-btn vi-mic";
    mic.innerHTML = `<span class="vi-dot"></span>${MIC_ICON}<span class="vi-label">${tr("语音", "Voice")}</span>`;
    const micTitle = tr(
      "按住说话，松开转文字（桌面端也可长按空格键 300ms）",
      "Hold to dictate, release to transcribe (or hold Space >300ms)",
    );
    mic.title = micTitle;
    mic.setAttribute("aria-label", micTitle);

    mic.addEventListener("pointerdown", (e) => {
      e.preventDefault();
      e.stopPropagation();
      this.pointerHeld = true;
      try {
        mic.setPointerCapture?.(e.pointerId);
      } catch {
        /* synthetic events or already-released pointers */
      }
      void this.startRecording("pointer");
    });
    const onPointerEnd = (e: PointerEvent) => {
      if (!this.pointerHeld) return;
      this.pointerHeld = false;
      try {
        if (mic.hasPointerCapture?.(e.pointerId))
          mic.releasePointerCapture(e.pointerId);
      } catch {
        /* ignore */
      }
      this.releaseRecording("pointer");
    };
    mic.addEventListener("pointerup", onPointerEnd);
    mic.addEventListener("pointercancel", onPointerEnd);
    mic.addEventListener("lostpointercapture", (e) => {
      // When pointer capture is lost mid-hold, stop recording cleanly.
      if (this.pointerHeld && e.buttons === 0) onPointerEnd(e);
    });
    mic.addEventListener("contextmenu", (e) => e.preventDefault());
    this.bindTouchResidueGuard(mic);

    const polish = document.createElement("button");
    polish.type = "button";
    polish.className = "vi-btn vi-polish";
    polish.innerHTML = `${POLISH_ICON}<span class="vi-label">${tr("润色", "Polish")}</span>`;
    polish.title = tr(
      "整理提示词逻辑，去除语气词",
      "Clean up filler words and organize the prompt",
    );
    polish.addEventListener("click", () => void this.polish());
    polish.addEventListener("pointerup", (e) => {
      if (e.pointerType === "touch") this.clearTouchResidue(polish);
    });
    this.bindTouchResidueGuard(polish);

    const settings = document.createElement("button");
    settings.type = "button";
    settings.className = "vi-btn vi-settings-btn";
    settings.textContent = "⚙";
    settings.title = tr("语音输入接口设置", "Voice input API settings");
    settings.addEventListener("click", () => this.openSettings());
    this.bindTouchResidueGuard(settings);

    options.append(mic, polish, settings);
    this.micBtn = mic;
    this.polishBtn = polish;
    this.settingsBtn = settings;
    this.syncButtonUi();
  }

  private syncButtonUi() {
    const mic = this.micBtn;
    if (mic) {
      mic.classList.toggle("is-starting", this.phase === "starting");
      mic.classList.toggle("is-recording", this.phase === "recording");
      mic.classList.toggle(
        "is-busy",
        this.phase === "transcribing" || this.phase === "polishing",
      );
      const label = mic.querySelector(".vi-label");
      if (label) {
        const elapsed = formatElapsedSeconds(Date.now() - this.stageStartedAt);
        label.textContent =
          this.phase === "starting"
            ? tr(`开启中 ${elapsed}s`, `Open ${elapsed}s`)
            : this.phase === "recording"
              ? tr(`录音中 ${elapsed}s`, `Rec ${elapsed}s`)
              : this.phase === "transcribing"
                ? tr(`识别中 ${elapsed}s`, `STT ${elapsed}s`)
                : tr("语音", "Voice");
      }
    }
    if (this.polishBtn) {
      this.polishBtn.disabled = this.phase !== "idle";
      this.polishBtn.classList.toggle("is-busy", this.phase === "polishing");
      this.polishBtn.classList.toggle(
        "is-polishing",
        this.phase === "polishing",
      );
      const label = this.polishBtn.querySelector(".vi-label");
      if (label) {
        label.textContent =
          this.phase === "polishing"
            ? tr(
                `润色中 ${formatElapsedSeconds(Date.now() - this.stageStartedAt)}s`,
                `Polish ${formatElapsedSeconds(Date.now() - this.stageStartedAt)}s`,
              )
            : tr("润色", "Polish");
      }
    }
    if (this.settingsBtn) {
      this.settingsBtn.disabled = this.phase !== "idle";
    }
  }

  private isHeld(source: HoldSource): boolean {
    return source === "pointer" ? this.pointerHeld : this.spaceHeld;
  }

  private clearTimers() {
    if (this.holdTimer !== null) {
      window.clearTimeout(this.holdTimer);
      this.holdTimer = null;
    }
    this.stopStageTimer();
  }

  private stopTracks(stream?: MediaStream | null) {
    const target = stream ?? this.stream;
    if (!target) return;
    for (const track of target.getTracks()) {
      try {
        track.stop();
      } catch {
        /* ignore */
      }
    }
    if (this.stream === target) this.stream = null;
  }

  private resetToIdle() {
    this.clearTimers();
    this.stopTracks();
    this.recorder = null;
    this.chunks = [];
    this.phase = "idle";
    this.spaceHeld = false;
    this.pointerHeld = false;
    this.holdTriggered = false;
    this.holdTarget = null;
    this.resetSpaceTracking();
    this.syncButtonUi();
  }

  private onKeyDown = (e: KeyboardEvent) => {
    if (e.code !== "Space" || isComposingEvent(e)) return;
    if (e.ctrlKey || e.metaKey || e.altKey || e.shiftKey) return;
    if (e.repeat) {
      // Once the 300ms hold timer fired, OS key-repeat events for Space must
      // never type into the textarea or scroll the page.
      if (this.spaceHeld && this.holdTriggered) {
        e.preventDefault();
        e.stopImmediatePropagation();
      }
      return;
    }
    if (this.spaceHeld) return;
    if (this.host?.isMobile()) return;
    if (document.querySelector("dialog[open], .dialog-card, .vi-settings"))
      return;
    if (isInteractiveSpaceTarget(e.target)) return;
    // Only intercept Space for push-to-talk on text inputs (e.g. the composer
    // textarea or a non-interactive surface), not buttons/selects (where Space
    // activates the focused control) or non-editable form fields.
    if (
      e.target instanceof HTMLElement &&
      (e.target instanceof HTMLInputElement ||
        e.target instanceof HTMLSelectElement) &&
      !isSpaceEditableTarget(e.target)
    ) {
      return;
    }

    this.spaceHeld = true;
    this.holdTriggered = false;
    this.holdTarget = e.target;
    // Do NOT preventDefault on initial keydown: if released within <=300ms we
    // keep the native space insertion untouched. Only when the 300ms timer
    // fires do we strip that single space and start recording.
    this.holdTimer = window.setTimeout(() => {
      this.holdTimer = null;
      if (!this.spaceHeld) return;
      this.holdTriggered = true;
      const el = isSpaceEditableTarget(this.holdTarget)
        ? (this.holdTarget as HTMLInputElement | HTMLTextAreaElement)
        : this.currentTextarea();
      if (el && el.isConnected) {
        // Remove the space inserted by this keydown. Prefer `inputType` tracking
        // recorded on `beforeinput` so we never strip a pre-existing space if
        // the browser inserted nothing (e.g. preventDefault by a host handler).
        const caretBeforeInput = this.spaceInputBeforeStart;
        const start =
          typeof el.selectionStart === "number"
            ? el.selectionStart
            : el.value.length;
        const end =
          typeof el.selectionEnd === "number" ? el.selectionEnd : start;
        let stripPos = -1;
        if (this.spaceWasInserted && start === end) {
          // Caret sits right after the inserted space.
          if (start >= 1 && el.value[start - 1] === " ") stripPos = start - 1;
          // Or selection/caret jumped elsewhere: find insertion position if still there.
          else if (
            caretBeforeInput !== null &&
            el.value[caretBeforeInput] === " "
          )
            stripPos = caretBeforeInput;
        } else if (
          caretBeforeInput !== null &&
          start !== end &&
          el.value[caretBeforeInput] === " "
        ) {
          // Selection case: input replaced selection [beforeStart, beforeEnd).
          stripPos = caretBeforeInput;
        }
        if (stripPos >= 0) {
          // Compute the value before the space keydown.
          let next: string;
          let nextCaret: number;
          if (
            this.spaceInputReplacedEnd !== null &&
            caretBeforeInput !== null
          ) {
            next =
              el.value.slice(0, caretBeforeInput) +
              this.spaceOriginalSelectedText +
              el.value.slice(stripPos + 1);
            nextCaret =
              caretBeforeInput + this.spaceOriginalSelectedText.length;
          } else {
            next = el.value.slice(0, stripPos) + el.value.slice(stripPos + 1);
            nextCaret = caretBeforeInput ?? stripPos;
          }
          const proto =
            el instanceof HTMLInputElement
              ? HTMLInputElement.prototype
              : HTMLTextAreaElement.prototype;
          const setter = Object.getOwnPropertyDescriptor(proto, "value")?.set;
          try {
            if (setter) setter.call(el, next);
            else el.value = next;
            el.dispatchEvent(new Event("input", { bubbles: true }));
          } catch {
            el.value = next;
            el.dispatchEvent(new Event("input", { bubbles: true }));
          }
          // Restore selection AFTER setting value + input event: React's controlled
          // value tracker re-applies selection to the end on `input` if selection
          // was not already set (Chrome default), so set it synchronously and on
          // the next frame after React flushes.
          const applyCaret = () => {
            try {
              el.setSelectionRange(nextCaret, nextCaret);
            } catch {
              /* ignore */
            }
          };
          applyCaret();
          requestAnimationFrame(applyCaret);
          window.setTimeout(applyCaret, 30);
        }
      }
      this.resetSpaceTracking();
      void this.startRecording("key");
    }, HOLD_MS);
  };

  private onBeforeInput = (e: InputEvent) => {
    if (!this.spaceHeld) return;
    // Record what the browser is about to insert on the initial keydown so
    // long-press cleanup is exact (including replacing a selection).
    if (
      !this.holdTriggered &&
      (e.inputType === "insertSpace" ||
        (e.inputType === "insertText" && e.data === " "))
    ) {
      const el =
        e.target instanceof HTMLTextAreaElement ||
        e.target instanceof HTMLInputElement
          ? e.target
          : null;
      if (el) {
        this.spaceWasInserted = true;
        this.spaceInputBeforeStart =
          typeof el.selectionStart === "number" ? el.selectionStart : null;
        this.spaceInputReplacedEnd =
          typeof el.selectionEnd === "number" ? el.selectionEnd : null;
        this.spaceOriginalSelectedText =
          this.spaceInputBeforeStart !== null &&
          this.spaceInputReplacedEnd !== null
            ? el.value.slice(
                this.spaceInputBeforeStart,
                this.spaceInputReplacedEnd,
              )
            : "";
      }
      return;
    }
    if (
      this.holdTriggered &&
      (e.inputType === "insertSpace" || e.inputType === "insertText")
    ) {
      e.preventDefault();
      e.stopImmediatePropagation();
    }
  };

  private resetSpaceTracking() {
    this.spaceWasInserted = false;
    this.spaceInputBeforeStart = null;
    this.spaceInputReplacedEnd = null;
    this.spaceOriginalSelectedText = "";
  }

  private onKeyPress = (e: KeyboardEvent) => {
    if (!this.spaceHeld || !this.holdTriggered) return;
    if (e.code === "Space" || e.key === " ") {
      e.preventDefault();
      e.stopImmediatePropagation();
    }
  };

  private onKeyUp = (e: KeyboardEvent) => {
    if (e.code !== "Space") return;
    const wasHeld = this.spaceHeld;
    const wasTriggered = this.holdTriggered;
    this.spaceHeld = false;
    this.holdTriggered = false;
    this.holdTarget = null;
    this.resetSpaceTracking();
    if (this.holdTimer !== null) {
      // Short press (<= HOLD_MS): leave native space input intact.
      window.clearTimeout(this.holdTimer);
      this.holdTimer = null;
      return;
    }
    if (wasHeld && wasTriggered) {
      e.preventDefault();
      e.stopImmediatePropagation();
      // Also swallow the compatibility click a button would emit on keyup.
      this.suppressNextClick();
      this.releaseRecording("key");
    }
  };

  private suppressNextClick() {
    const swallow = (ev: Event) => {
      ev.preventDefault();
      ev.stopImmediatePropagation();
    };
    window.addEventListener("click", swallow, true);
    window.setTimeout(
      () => window.removeEventListener("click", swallow, true),
      120,
    );
  }

  private onWindowBlur = () => {
    // On mobile WebViews, the OS permission dialog fires window blur!
    // Do NOT cancel an active "starting" attempt on window blur while a
    // permission prompt might be open; instead, leave it to resolve and be
    // handled by the "finger already released" check.
    if (this.phase === "starting") return;
    this.spaceHeld = false;
    this.pointerHeld = false;
    this.holdTriggered = false;
    this.holdTarget = null;
    this.resetSpaceTracking();
    if (this.holdTimer !== null) {
      window.clearTimeout(this.holdTimer);
      this.holdTimer = null;
    }
    if (this.phase === "recording") {
      this.finishRecordingAttempt(true);
    }
  };

  private onVisibilityChange = () => {
    if (document.visibilityState === "hidden" && this.phase === "starting")
      return;
    if (document.visibilityState === "hidden" && this.phase === "recording") {
      this.pointerHeld = false;
      this.spaceHeld = false;
      this.holdTriggered = false;
      this.finishRecordingAttempt(true);
    }
  };

  private releaseRecording(source: HoldSource) {
    if (source === "pointer") this.pointerHeld = false;
    else this.spaceHeld = false;
    if (this.phase !== "recording") {
      // Still waiting on getUserMedia: the resolver checks isHeld(source) when
      // the stream arrives and closes it cleanly if the finger is gone.
      return;
    }
    // Release always stops the recording (user-triggered release -> transcribe).
    this.finishRecordingAttempt(true);
  }

  private async startRecording(source: HoldSource) {
    if (this.phase !== "idle") {
      if (this.phase === "transcribing") {
        this.notify(
          tr(
            "正在识别上一段语音，请稍候…",
            "Still transcribing the previous recording…",
          ),
          "info",
          2000,
        );
      }
      return;
    }
    if (this.host?.isDisabled()) return;

    if (
      !navigator.mediaDevices?.getUserMedia ||
      typeof MediaRecorder === "undefined"
    ) {
      this.notify(
        tr(
          "当前浏览器不支持录音（需 HTTPS 且浏览器支持 MediaRecorder）",
          "Recording unavailable (requires HTTPS and MediaRecorder)",
        ),
        "error",
        6000,
        true,
      );
      return;
    }

    const token = ++this.attempt;
    this.phase = "starting";
    this.chunks = [];
    this.startStageTimer("starting");
    this.syncButtonUi();

    let stream: MediaStream;
    try {
      stream = await openMicStream();
    } catch (error) {
      if (token !== this.attempt) return;
      this.stopStageTimer();
      this.resetToIdle();
      const errName = (error as { name?: string })?.name || "";
      const msg =
        errName === "NotAllowedError" || errName === "PermissionDeniedError"
          ? tr(
              "麦克风权限被拒绝。请在系统/浏览器设置中允许本网站和 App 的麦克风权限后再试。",
              "Microphone permission denied. Allow microphone access in system/browser settings and try again.",
            )
          : errName === "NotFoundError" || errName === "DevicesNotFoundError"
            ? tr("未找到可用的麦克风设备。", "No microphone device found.")
            : errName === "NotReadableError"
              ? tr(
                  "无法读取麦克风音频（可能被其他通话/录音应用占用，或容器音频路由受限）。请关闭其他占用麦克风的应用后重试。",
                  "Microphone audio could not be read (busy or blocked by another app/container). Close other apps using the microphone and retry.",
                )
              : tr(
                  `无法打开麦克风：${String(error)}`,
                  `Cannot open microphone: ${String(error)}`,
                );
      this.notify(msg, "error", 6500, true);
      return;
    }

    // Stale attempt (already cancelled/restarted) or finger already released
    // while the permission dialog was on screen: never leave a ghost recording.
    const stale = token !== this.attempt || this.phase !== "starting";
    if (stale) {
      this.stopTracks(stream);
      return;
    }
    if (!this.isHeld(source)) {
      this.stopTracks(stream);
      this.resetToIdle();
      this.notify(
        source === "key"
          ? tr(
              "麦克风已就绪，请重新长按空格键说话（松开即转文字）",
              "Microphone ready — hold Space again to dictate",
            )
          : tr(
              "麦克风已就绪，请再次按住「语音」按钮说话（松开即转文字）",
              "Microphone ready — press and hold Voice again to dictate",
            ),
        "ok",
        6500,
      );
      return;
    }

    this.stream = stream;
    const mimeType = pickMime();
    let recorder: MediaRecorder;
    try {
      recorder = mimeType
        ? new MediaRecorder(stream, { mimeType })
        : new MediaRecorder(stream);
    } catch (error) {
      this.stopTracks(stream);
      this.resetToIdle();
      this.notify(
        tr(
          `无法启动录音器：${String(error)}`,
          `Cannot start recorder: ${String(error)}`,
        ),
        "error",
        6000,
        true,
      );
      return;
    }

    const effectiveMime = recorder.mimeType || mimeType || "audio/webm";
    this.recorder = recorder;
    this.chunks = [];
    this.recordStartedAt = Date.now();

    recorder.ondataavailable = (ev) => {
      if (ev.data && ev.data.size > 0) this.chunks.push(ev.data);
    };
    recorder.onerror = (ev) => {
      console.error("[rpi-voice-input] MediaRecorder error", ev);
      if (this.phase === "recording") {
        this.notify(
          tr("录音过程出错，请重试", "Recording error, please try again"),
          "error",
          5000,
          true,
        );
        this.resetToIdle();
      }
    };
    recorder.onstop = () => {
      const elapsed = Date.now() - this.recordStartedAt;
      const blob = new Blob(this.chunks, { type: effectiveMime.split(";")[0] });
      this.chunks = [];
      this.stopTracks();
      if (this.phase !== "transcribing") {
        this.resetToIdle();
        return;
      }
      if (elapsed < MIN_RECORD_MS || blob.size < 1200) {
        this.resetToIdle();
        this.notify(
          tr(
            "录音时间太短或没有声音，请按住按钮至少半秒并正常说话",
            "Recording too short or silent — hold for at least half a second while speaking",
          ),
          "error",
          5000,
          true,
        );
        return;
      }
      void this.transcribe(blob, effectiveMime);
    };

    try {
      // Request timeslices so dataavailable flushes regularly even if the page
      // is briefly backgrounded during a long hold.
      recorder.start(200);
    } catch (error) {
      this.stopTracks(stream);
      this.resetToIdle();
      this.notify(
        tr(
          `录音启动失败：${String(error)}`,
          `Failed to start recording: ${String(error)}`,
        ),
        "error",
        5000,
        true,
      );
      return;
    }

    this.phase = "recording";
    this.startStageTimer("recording");
    this.syncButtonUi();
  }

  private finishRecordingAttempt(userStopped: boolean) {
    if (this.phase !== "recording") return;
    this.clearTimers();
    this.phase = "transcribing";
    this.startStageTimer("transcribing");
    this.syncButtonUi();
    try {
      if (this.recorder && this.recorder.state !== "inactive") {
        if (userStopped) {
          try {
            this.recorder.requestData();
          } catch {
            /* ignore */
          }
        }
        this.recorder.stop();
      } else {
        // Fallback if recorder state was already inactive without firing onstop.
        window.setTimeout(() => {
          if (this.phase === "transcribing") this.resetToIdle();
        }, 500);
      }
    } catch {
      this.resetToIdle();
    }
  }

  private currentTextarea(): HTMLTextAreaElement | null {
    try {
      const fromHost = this.host?.getElement?.();
      if (fromHost && fromHost.isConnected) return fromHost;
    } catch {
      /* fall through to live DOM */
    }
    const el =
      document.querySelector<HTMLTextAreaElement>(".composer textarea");
    return el && el.isConnected ? el : null;
  }

  /**
   * Insert text at the caret into the live composer. Writes via the native
   * HTMLTextAreaElement value setter + input event so React's onChange picks it
   * up immediately (works even when the host bridge's sessionId is stale), and
   * only relies on host.setDraft when it actually updates the live value.
   */
  private insertAtCaret(
    text: string,
    explicitEl?: HTMLTextAreaElement,
    moveCaret = true,
  ): boolean {
    const el =
      explicitEl && explicitEl.isConnected
        ? explicitEl
        : this.currentTextarea();
    if (!el) return false;
    const start =
      typeof el.selectionStart === "number"
        ? el.selectionStart
        : el.value.length;
    const end = typeof el.selectionEnd === "number" ? el.selectionEnd : start;
    const before = el.value.slice(0, start);
    const after = el.value.slice(end);
    const needsLeadingSpace =
      text.trim().length > 0 && before.length > 0 && !/\s$/.test(before);
    const insertion = needsLeadingSpace ? ` ${text}` : text;
    const next = before + insertion + after;
    const nextCaret = before.length + insertion.length;

    const nativeSetter = Object.getOwnPropertyDescriptor(
      HTMLTextAreaElement.prototype,
      "value",
    )?.set;
    try {
      if (nativeSetter) nativeSetter.call(el, next);
      else el.value = next;
      el.dispatchEvent(new Event("input", { bubbles: true }));
    } catch {
      el.value = next;
      el.dispatchEvent(new Event("input", { bubbles: true }));
    }

    if (moveCaret) {
      requestAnimationFrame(() => {
        const live = this.currentTextarea() ?? el;
        try {
          live.focus();
          live.setSelectionRange(nextCaret, nextCaret);
        } catch {
          /* ignore */
        }
      });
    }
    return true;
  }

  private friendlyError(raw: string): string {
    if (/DECODE_ERROR|InvalidParameter|format|decode/i.test(raw)) {
      return tr(
        "录音格式无法识别或录音太短。请按住按钮正常说话至少 1 秒后再松开。",
        "Audio could not be decoded or was too short. Hold and speak for at least 1 second.",
      );
    }
    if (/InvalidApiKey|401|Unauthorized/i.test(raw)) {
      return tr(
        "语音识别 API Key 无效，请点 ⚙ 检查设置",
        "Invalid STT API key — check settings (⚙)",
      );
    }
    if (/ModelNotFound|model_not_found|Model not exist/i.test(raw)) {
      return tr(
        "语音识别模型名不存在，请点 ⚙ 检查模型名",
        "STT model not found — check model name in settings (⚙)",
      );
    }
    if (/failed to fetch|networkerror|load failed/i.test(raw)) {
      return tr(
        "网络连接中断，请检查网络或刷新页面后重试",
        "Network connection interrupted — check your connection and retry",
      );
    }
    return tr(`语音识别失败：${raw}`, `Transcription failed: ${raw}`);
  }

  private async transcribe(blob: Blob, recorderMime: string) {
    this.phase = "transcribing";
    this.startStageTimer("transcribing");
    this.syncButtonUi();
    try {
      const audio = await blobToBase64(blob);
      const result = await apiRequest<{
        ok: boolean;
        text?: string;
        error?: string;
      }>("/stt", {
        audio,
        mimeType: recorderMime || blob.type || "audio/webm",
      });
      const text = (result.text || "").trim();
      if (!text) {
        this.resetToIdle();
        this.notify(
          tr(
            "没有识别到语音内容，请靠近麦克风大声一点再试",
            "No speech recognized — speak closer to the microphone",
          ),
          "info",
          5000,
          true,
        );
        return;
      }
      const el = this.currentTextarea();
      const inserted = el ? this.insertAtCaret(text, el) : false;
      if (!inserted) {
        // Fallback to host bridge if no textarea is mounted yet.
        try {
          const cur = this.host?.getDraft() ?? "";
          this.host?.setDraft((cur ? `${cur} ` : "") + text);
        } catch {
          /* ignore */
        }
      }
      this.resetToIdle();
      this.notify(
        tr("已识别并填入输入框", "Inserted transcript into composer"),
        "ok",
        2200,
      );
    } catch (error) {
      this.resetToIdle();
      const raw = error instanceof Error ? error.message : String(error);
      this.notify(this.friendlyError(raw), "error", 7000, true);
    }
  }

  private async polish() {
    if (this.phase !== "idle") return;
    const el = this.currentTextarea();
    const current = el?.value ?? this.host?.getDraft() ?? "";
    if (!current.trim()) {
      this.notify(
        tr("输入框为空，无需润色", "The composer is empty"),
        "info",
        3000,
      );
      return;
    }
    this.phase = "polishing";
    this.startStageTimer("polishing");
    this.syncButtonUi();
    try {
      const result = await apiRequest<{
        ok: boolean;
        text?: string;
        error?: string;
      }>("/polish", {
        text: current,
      });
      const polished = (result.text || "").trim();
      if (!polished) throw new Error("empty polish result");
      const target = this.currentTextarea();
      if (target) {
        const setter = Object.getOwnPropertyDescriptor(
          HTMLTextAreaElement.prototype,
          "value",
        )?.set;
        if (setter) setter.call(target, polished);
        else target.value = polished;
        target.dispatchEvent(new Event("input", { bubbles: true }));
        target.focus();
        target.setSelectionRange(polished.length, polished.length);
      }
      this.resetToIdle();
      this.notify(tr("润色完成", "Prompt polished"), "ok", 2200);
    } catch (error) {
      this.resetToIdle();
      this.notify(
        tr(`润色失败：${String(error)}`, `Polish failed: ${String(error)}`),
        "error",
        6000,
        true,
      );
    }
  }

  private openSettings() {
    if (document.querySelector(".vi-settings")) return;
    const cfg = this.config;
    if (!cfg) {
      this.notify(
        tr("配置尚未加载，请稍候…", "Configuration is loading…"),
        "info",
        2500,
      );
      void this.loadConfig().then(() => this.openSettings());
      return;
    }
    const overlay = document.createElement("div");
    overlay.className = "vi-settings";
    overlay.innerHTML = `
<div class="vi-settings-card" role="dialog" aria-modal="true" aria-label="Voice Input Settings">
  <div class="vi-settings-head"><h3>${tr("语音输入接口设置", "Voice Input Settings")}</h3><button type="button" class="vi-btn vi-close">✕</button></div>
  <div class="vi-error"></div>
  <div class="vi-settings-section">
    <h4>${tr("语音识别 STT（当前：千问 qwen-audio-3.1-asr-flash）", "Speech to Text (OpenAI-compatible or DashScope native)")}</h4>
    <div class="vi-row"><label>Base URL</label><input data-field="stt.baseUrl" value="${escapeHtml(cfg.stt.baseUrl)}" placeholder="https://dashscope.aliyuncs.com/compatible-mode/v1"/></div>
    <div class="vi-row"><label>Model</label><input data-field="stt.model" value="${escapeHtml(cfg.stt.model)}" placeholder="qwen-audio-3.1-asr-flash"/></div>
    <div class="vi-row"><label>API Key${cfg.stt.hasApiKey ? " (已保存，留空保持不变)" : ""}</label><input data-field="stt.apiKey" type="password" placeholder="${cfg.stt.hasApiKey ? "••••••••" : "sk-..."}"/></div>
    <div class="vi-row"><label>${tr("语言提示（可选，如 zh / en）", "Language hint (optional: zh / en)")}</label><input data-field="language" value="${escapeHtml(cfg.language)}"/></div>
  </div>
  <div class="vi-settings-section">
    <h4>${tr("提示词润色（OpenAI 兼容 Chat Completions）", "Prompt Polish (OpenAI-compatible)")}</h4>
    <div class="vi-row"><label>${tr("快捷预设", "Preset")}</label><select data-field="preset"><option value="">${tr("自定义 / 保持当前", "Custom / keep current")}</option>${cfg.presets.map((p) => `<option value="${escapeHtml(p.id)}">${escapeHtml(p.label)}</option>`).join("")}</select></div>
    <div class="vi-row"><label>Base URL</label><input data-field="polish.baseUrl" value="${escapeHtml(cfg.polish.baseUrl)}" placeholder="https://dashscope.aliyuncs.com/compatible-mode/v1"/></div>
    <div class="vi-row"><label>Model</label><input data-field="polish.model" value="${escapeHtml(cfg.polish.model)}" placeholder="qwen-plus"/></div>
    <div class="vi-row"><label>API Key${cfg.polish.hasApiKey ? " (已保存，留空保持不变)" : ""}</label><input data-field="polish.apiKey" type="password" placeholder="${cfg.polish.hasApiKey ? "••••••••" : "sk-..."}"/></div>
    <div class="vi-row"><label>${tr("润色指令", "Polish instruction")}</label><textarea data-field="polishPrompt">${escapeHtml(cfg.polishPrompt)}</textarea></div>
  </div>
  <div class="vi-note">${tr("配置保存在主机 ~/.rpi/agent/voice-input.json；支持通义千问、DeepSeek、OpenAI 及任意兼容接口。", "Saved on the host at ~/.rpi/agent/voice-input.json. Supports Qwen, DeepSeek, OpenAI and any compatible endpoint.")}</div>
  <div class="vi-actions"><button type="button" class="vi-btn vi-cancel">${tr("取消", "Cancel")}</button><button type="button" class="vi-btn vi-save">${tr("保存", "Save")}</button></div>
</div>`;
    document.body.appendChild(overlay);
    const close = () => overlay.remove();
    overlay.querySelector(".vi-close")?.addEventListener("click", close);
    overlay.querySelector(".vi-cancel")?.addEventListener("click", close);
    overlay.addEventListener("click", (e) => {
      if (e.target === overlay) close();
    });
    const field = (name: string) =>
      overlay.querySelector<
        HTMLInputElement | HTMLTextAreaElement | HTMLSelectElement
      >(`[data-field="${name}"]`);
    const preset = field("preset") as HTMLSelectElement | null;
    preset?.addEventListener("change", () => {
      const chosen = cfg.presets.find((p) => p.id === preset.value);
      if (!chosen) return;
      const base = field("polish.baseUrl");
      const model = field("polish.model");
      if (base) base.value = chosen.baseUrl;
      if (model) model.value = chosen.model;
      const sttBase = field("stt.baseUrl");
      const sttModel = field("stt.model");
      if (sttBase)
        sttBase.value =
          chosen.id === "openai" ? "https://api.openai.com/v1" : chosen.baseUrl;
      if (sttModel) {
        sttModel.value =
          chosen.id === "openai"
            ? "whisper-1"
            : chosen.id === "qwen"
              ? "qwen-audio-3.1-asr-flash"
              : "paraformer-v2";
      }
    });
    overlay.querySelector(".vi-save")?.addEventListener("click", async () => {
      const errorEl = overlay.querySelector<HTMLElement>(".vi-error");
      const payload: Record<string, unknown> = {
        stt: {
          baseUrl: field("stt.baseUrl")?.value ?? "",
          model: field("stt.model")?.value ?? "",
        },
        polish: {
          baseUrl: field("polish.baseUrl")?.value ?? "",
          model: field("polish.model")?.value ?? "",
        },
        language: field("language")?.value ?? "",
        polishPrompt: field("polishPrompt")?.value ?? "",
      };
      const sttKey = field("stt.apiKey")?.value ?? "";
      const polishKey = field("polish.apiKey")?.value ?? "";
      if (sttKey) (payload.stt as Record<string, unknown>).apiKey = sttKey;
      if (polishKey)
        (payload.polish as Record<string, unknown>).apiKey = polishKey;
      try {
        const res = await apiRequest<{ ok: boolean; config?: PublicConfig }>(
          "/config",
          payload,
        );
        this.config = res.config ?? null;
        close();
        this.notify(
          tr("语音输入设置已保存", "Voice input settings saved"),
          "ok",
          3000,
        );
      } catch (error) {
        if (errorEl) errorEl.textContent = String(error);
      }
    });
  }
}

export {};

function boot() {
  new VoiceInputPlugin();
}

boot();
