/**
 * rpi-voice-input — Web UI plugin for rpi-web.
 *
 * Mounted automatically when the `rpi-voice-input` extension is installed.
 * No changes to rpi-web's frontend are required.
 *
 * - Hold Space (desktop) or the mic button (mobile) to record; release to transcribe.
 * - Transcriptions are inserted at the current caret (incremental dictation).
 * - "Polish" cleans filler words and organizes the prompt via a configurable
 *   OpenAI-compatible chat completions endpoint.
 * - Settings panel configures custom STT / polish endpoints (Qwen / DashScope,
 *   OpenAI, DeepSeek, or any compatible gateway).
 */

const API = "/api/v1/extensions/rpi-voice-input/api";
const HOLD_MS = 200;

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
  const lang = (document.documentElement.lang || navigator.language || "").toLowerCase();
  return lang.startsWith("zh") ? zh : en;
}

async function apiRequest<T>(path: string, body?: unknown): Promise<T> {
  const headers: Record<string, string> = { "x-rpi-web": "1" };
  if (body !== undefined) headers["Content-Type"] = "application/json";
  const response = await fetch(`${API}${path}`, {
    method: body === undefined ? "GET" : "POST",
    headers,
    body: body === undefined ? undefined : JSON.stringify(body),
    credentials: "same-origin",
  });
  let data: Record<string, unknown> = {};
  try {
    data = (await response.json()) as Record<string, unknown>;
  } catch {
    throw new Error(`HTTP ${response.status}`);
  }
  if (!response.ok || data.ok === false) {
    throw new Error(String(data.error || `HTTP ${response.status}`));
  }
  return data as T;
}

function insertAtCursor(textarea: HTMLTextAreaElement, text: string, setDraft: (v: string) => void) {
  const start = textarea.selectionStart ?? textarea.value.length;
  const end = textarea.selectionEnd ?? start;
  const before = textarea.value.slice(0, start);
  const after = textarea.value.slice(end);
  const needsLeadingSpace =
    before.length > 0 && !/\s$/.test(before) && !/^\s/.test(text);
  const insertion = needsLeadingSpace ? ` ${text}` : text;
  const next = before + insertion + after;
  setDraft(next);
  requestAnimationFrame(() => {
    const caret = before.length + insertion.length;
    textarea.focus();
    textarea.setSelectionRange(caret, caret);
  });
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

function pickMime(): string {
  const candidates = ["audio/webm;codecs=opus", "audio/webm", "audio/mp4", "audio/ogg;codecs=opus"];
  for (const mime of candidates) {
    if (typeof MediaRecorder !== "undefined" && MediaRecorder.isTypeSupported(mime)) {
      return mime.split(";")[0];
    }
  }
  return "audio/webm";
}

function escapeHtml(text: string): string {
  return text.replace(/[&<>"']/g, (c) => ({
    "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;",
  })[c] || c);
}

function createStyles() {
  const style = document.createElement("style");
  style.textContent = `
.composer-options{display:flex;align-items:center;gap:4px;flex-wrap:wrap}
.vi-btn{display:inline-flex;align-items:center;justify-content:center;gap:5px;height:28px;padding:0 8px;border:1px solid var(--line,#d9d9e0);border-radius:7px;background:transparent;color:var(--text,#333);font-size:12px;cursor:pointer;transition:background .12s,border-color .12s,color .12s}
.vi-btn:hover:not(:disabled){background:var(--hover,#f2f2f6);border-color:var(--blue,#4b7bec)}
.vi-btn:disabled{opacity:.45;cursor:not-allowed}
.vi-btn .vi-dot{width:8px;height:8px;border-radius:50%;background:var(--text,#555)}
.vi-btn.is-recording{border-color:#e5484d;background:rgba(229,72,77,.12);color:#e5484d}
.vi-btn.is-recording .vi-dot{background:#e5484d;animation:vi-pulse 1s infinite}
.vi-btn.is-busy{opacity:.7}
.vi-btn svg{width:14px;height:14px;flex:none}
@keyframes vi-pulse{0%,100%{opacity:1;transform:scale(1)}50%{opacity:.35;transform:scale(1.35)}}
.composer.vi-hold-active textarea::placeholder{opacity:.3}
.vi-hold-hint{position:absolute;top:6px;right:14px;display:flex;align-items:center;gap:6px;padding:3px 8px;border-radius:6px;background:var(--bg-soft,#1d1d22);color:var(--text-muted,#888);font-size:11px;pointer-events:none;opacity:0;transition:opacity .15s;z-index:2}
.composer.vi-hold-active .vi-hold-hint{opacity:1}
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

class VoiceInputPlugin {
  private host: ComposerHost | null = null;
  private micBtn: HTMLButtonElement | null = null;
  private polishBtn: HTMLButtonElement | null = null;
  private hint: HTMLDivElement | null = null;
  private composer: HTMLElement | null = null;
  private recording = false;
  private busy = false;
  private holdTimer: number | null = null;
  private recorder: MediaRecorder | null = null;
  private chunks: Blob[] = [];
  private spaceDown = false;
  private config: PublicConfig | null = null;

  constructor() {
    createStyles();
    window.__RPI_VOICE_INPUT__ = { register: (host) => this.attach(host) };
    void this.loadConfig();
    this.observe();
    window.addEventListener("keydown", this.onKeyDown, true);
    window.addEventListener("keyup", this.onKeyUp, true);
    window.addEventListener("blur", this.onBlur);
  }

  private async loadConfig() {
    try {
      const res = await apiRequest<{ ok: boolean; config?: PublicConfig }>("/config");
      this.config = res.config ?? null;
      this.updateHint();
    } catch {
      /* API may be briefly unavailable; keep default endpoints. */
    }
  }

  /** Re-attach controls whenever rpi-web re-renders the composer. */
  private observe() {
    const scan = () => {
      const textarea = document.querySelector<HTMLTextAreaElement>(".composer textarea");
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
    new MutationObserver(scan).observe(document.body, { childList: true, subtree: true });
    scan();
  }

  private attach(host: ComposerHost): () => void {
    this.host = host;
    this.updateHint();
    return () => {
      if (this.host === host) this.host = null;
    };
  }

  private detachControls() {
    this.micBtn?.remove();
    this.polishBtn?.remove();
    this.hint?.remove();
    this.micBtn = this.polishBtn = this.hint = null;
    this.composer = null;
  }

  private installControls(composer: HTMLElement, options: HTMLElement) {
    const hint = document.createElement("div");
    hint.className = "vi-hold-hint";
    composer.appendChild(hint);
    this.hint = hint;

    const mic = document.createElement("button");
    mic.type = "button";
    mic.className = "vi-btn vi-mic";
    mic.innerHTML = `<span class="vi-dot"></span>${MIC_ICON}<span>${tr("语音", "Voice")}</span>`;
    const micTitle = tr("按住录音，松开转文字（桌面端也可长按空格键）", "Hold to record, release to transcribe (or hold Space on desktop)");
    mic.title = micTitle;
    mic.setAttribute("aria-label", micTitle);
    mic.addEventListener("pointerdown", (e) => {
      e.preventDefault();
      mic.setPointerCapture?.(e.pointerId);
      this.startRecording();
    });
    const stopPointer = () => this.stopRecording();
    mic.addEventListener("pointerup", stopPointer);
    mic.addEventListener("pointercancel", stopPointer);
    mic.addEventListener("lostpointercapture", stopPointer);

    const polish = document.createElement("button");
    polish.type = "button";
    polish.className = "vi-btn vi-polish";
    polish.innerHTML = `${POLISH_ICON}<span>${tr("润色", "Polish")}</span>`;
    polish.title = tr("整理提示词逻辑，去除语气词", "Clean up filler words and organize the prompt");
    polish.addEventListener("click", () => void this.polish());

    const settings = document.createElement("button");
    settings.type = "button";
    settings.className = "vi-btn vi-settings-btn";
    settings.textContent = "⚙";
    settings.title = tr("语音输入接口设置", "Voice input API settings");
    settings.addEventListener("click", () => this.openSettings());

    options.append(mic, polish, settings);
    this.micBtn = mic;
    this.polishBtn = polish;
    this.updateHint();
  }

  private updateHint() {
    if (!this.hint) return;
    if (this.host?.isMobile()) {
      this.hint.textContent = tr("按住麦克风按钮录音", "Hold the mic button to dictate");
      if (this.micBtn) this.micBtn.style.display = "inline-flex";
    } else {
      this.hint.textContent = tr("按住空格键录音，松开转文字", "Hold Space to dictate, release to transcribe");
    }
  }

  private onKeyDown = (e: KeyboardEvent) => {
    if (e.code !== "Space" || this.spaceDown || e.ctrlKey || e.metaKey || e.altKey || e.repeat) return;
    if (this.host?.isDisabled() || this.host?.isMobile()) return;
    if (document.querySelector("dialog[open], .dialog-card, .vi-settings")) return;
    this.spaceDown = true;
    e.preventDefault();
    this.holdTimer = window.setTimeout(() => this.startRecording(), HOLD_MS);
  };

  private onKeyUp = (e: KeyboardEvent) => {
    if (e.code !== "Space" || !this.spaceDown) return;
    this.spaceDown = false;
    if (this.holdTimer !== null) {
      window.clearTimeout(this.holdTimer);
      this.holdTimer = null;
      return;
    }
    if (this.recording) {
      e.preventDefault();
      this.stopRecording();
    }
  };

  private onBlur = () => {
    this.spaceDown = false;
    if (this.holdTimer !== null) {
      window.clearTimeout(this.holdTimer);
      this.holdTimer = null;
    }
    if (this.recording) this.stopRecording();
  };

  private async startRecording() {
    if (this.recording || this.busy || this.host?.isDisabled()) return;
    if (!navigator.mediaDevices?.getUserMedia || typeof MediaRecorder === "undefined") {
      this.host?.note(tr("当前浏览器不支持录音（需要 HTTPS 或 localhost）", "Recording unavailable (requires HTTPS or localhost)"));
      return;
    }
    try {
      const stream = await navigator.mediaDevices.getUserMedia({ audio: true });
      const mimeType = pickMime();
      this.chunks = [];
      const recorder = new MediaRecorder(stream, { mimeType });
      this.recorder = recorder;
      recorder.ondataavailable = (e) => {
        if (e.data.size > 0) this.chunks.push(e.data);
      };
      recorder.onstop = () => {
        for (const track of stream.getTracks()) track.stop();
        const blob = new Blob(this.chunks, { type: mimeType });
        this.chunks = [];
        if (blob.size > 0) void this.transcribe(blob);
      };
      recorder.start();
      this.recording = true;
      this.micBtn?.classList.add("is-recording");
      this.composer?.classList.add("vi-hold-active");
    } catch (error) {
      this.host?.note(tr(`无法打开麦克风：${String(error)}`, `Microphone unavailable: ${String(error)}`));
    }
  }

  private stopRecording() {
    if (!this.recording) return;
    this.recording = false;
    this.micBtn?.classList.remove("is-recording");
    this.composer?.classList.remove("vi-hold-active");
    try {
      if (this.recorder && this.recorder.state !== "inactive") this.recorder.stop();
    } catch {
      /* ignore */
    }
    this.recorder = null;
  }

  private async transcribe(blob: Blob) {
    const textarea = this.host?.getElement() ?? null;
    const setDraft = this.host?.setDraft;
    if (!textarea || !setDraft) return;
    this.busy = true;
    this.micBtn?.classList.add("is-busy");
    try {
      const audio = await blobToBase64(blob);
      const result = await apiRequest<{ ok: boolean; text?: string; error?: string }>("/stt", {
        audio,
        mimeType: blob.type || pickMime(),
      });
      const text = (result.text || "").trim();
      if (text) insertAtCursor(textarea, text, setDraft);
      else this.host?.note(tr("没有识别到语音", "No speech recognized"));
    } catch (error) {
      this.host?.note(tr(`语音识别失败：${String(error)}`, `Transcription failed: ${String(error)}`));
    } finally {
      this.busy = false;
      this.micBtn?.classList.remove("is-busy");
    }
  }

  private async polish() {
    const textarea = this.host?.getElement();
    const setDraft = this.host?.setDraft;
    if (!textarea || !setDraft) return;
    const current = this.host?.getDraft() ?? textarea.value;
    if (!current.trim()) {
      this.host?.note(tr("输入框为空，无需润色", "The composer is empty"));
      return;
    }
    this.busy = true;
    this.polishBtn?.classList.add("is-busy");
    try {
      const result = await apiRequest<{ ok: boolean; text?: string; error?: string }>("/polish", {
        text: current,
      });
      const polished = (result.text || "").trim();
      if (!polished) throw new Error("empty polish result");
      setDraft(polished);
      requestAnimationFrame(() => {
        textarea.focus();
        textarea.setSelectionRange(polished.length, polished.length);
      });
    } catch (error) {
      this.host?.note(tr(`润色失败：${String(error)}`, `Polish failed: ${String(error)}`));
    } finally {
      this.busy = false;
      this.polishBtn?.classList.remove("is-busy");
    }
  }

  private openSettings() {
    if (document.querySelector(".vi-settings")) return;
    const cfg = this.config;
    if (!cfg) {
      this.host?.note(tr("配置尚未加载", "Configuration is not loaded yet"));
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
    <h4>${tr("语音识别 STT（OpenAI 兼容或 DashScope 原生）", "Speech to Text (OpenAI-compatible or DashScope native)")}</h4>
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
      overlay.querySelector<HTMLInputElement | HTMLTextAreaElement | HTMLSelectElement>(`[data-field="${name}"]`);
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
      if (sttBase) sttBase.value = chosen.id === "openai" ? "https://api.openai.com/v1" : chosen.baseUrl;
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
      if (polishKey) (payload.polish as Record<string, unknown>).apiKey = polishKey;
      try {
        const res = await apiRequest<{ ok: boolean; config?: PublicConfig }>("/config", payload);
        this.config = res.config ?? null;
        close();
        this.host?.note(tr("语音输入设置已保存", "Voice input settings saved"));
      } catch (error) {
        if (errorEl) errorEl.textContent = String(error);
      }
    });
  }
}

export {};

function boot() {
  const plugin = new VoiceInputPlugin();
  void plugin;
}

boot();
