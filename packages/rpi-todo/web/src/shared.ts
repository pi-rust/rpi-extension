/**
 * Shared helpers for the rpi-todo and rpi-goal Web status extensions.
 * Both bundles are self-contained ES modules; the host owns the toolbar button
 * and the overlay container, while the extension fills the overlay content.
 */
import type { ExtensionHostBridge } from "@rpi/web-extension-sdk";

export const TODO_ICON =
  '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M9 11l3 3L22 4"/><path d="M21 12v7a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h11"/></svg>';

export const GOAL_ICON =
  '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><circle cx="12" cy="12" r="9"/><circle cx="12" cy="12" r="5"/><circle cx="12" cy="12" r="1"/></svg>';

export function tr(host: ExtensionHostBridge, zh: string, en: string): string {
  const lang = (document.documentElement.lang || navigator.language || "").toLowerCase();
  return lang.startsWith("zh") ? zh : en;
}

let stylesInjected = false;
export function ensureStyles(href: string) {
  if (stylesInjected) return;
  stylesInjected = true;
  const link = el("link");
  link.rel = "stylesheet";
  link.href = href;
  document.head.appendChild(link);
}

export function el<K extends keyof HTMLElementTagNameMap>(
  tag: K,
  className?: string,
  text?: string,
): HTMLElementTagNameMap[K] {
  const node = document.createElement(tag);
  if (className) node.className = className;
  if (text !== undefined) node.textContent = text;
  return node;
}

export interface StatusOverlay {
  show: () => void;
  hide: () => void;
  setContent: (content: HTMLElement) => void;
  dispose: () => void;
}

/** Host-owned dialog-style overlay for read-only extension status cards. */
export function createStatusOverlay(
  host: ExtensionHostBridge,
  id: string,
  title: string,
): StatusOverlay {
  const root = el("div", `rpi-ext-panel rpi-ext-panel-${id}`);
  root.dataset.extensionPanel = id;
  root.hidden = true;

  const card = el("div", "rpi-ext-panel-card");
  card.setAttribute("role", "dialog");
  card.setAttribute("aria-modal", "false");
  card.setAttribute("aria-label", title);
  const head = el("div", "rpi-ext-panel-head");
  head.appendChild(el("strong", "rpi-ext-panel-title", title));
  const close = el("button", "icon-button rpi-ext-panel-close");
  close.type = "button";
  close.textContent = "×";
  close.addEventListener("click", () => hide());
  head.appendChild(close);
  const body = el("div", "rpi-ext-panel-body");
  card.append(head, body);
  root.appendChild(card);
  document.body.appendChild(root);

  const onPointerDown = (event: PointerEvent) => {
    if (event.target === root) hide();
  };
  const onKeyDown = (event: KeyboardEvent) => {
    if (event.key === "Escape" && !root.hidden) hide();
  };
  root.addEventListener("pointerdown", onPointerDown);
  document.addEventListener("keydown", onKeyDown);

  function show() {
    root.hidden = false;
    close.focus();
  }
  function hide() {
    root.hidden = true;
  }
  function setContent(content: HTMLElement) {
    body.replaceChildren(content);
  }
  function dispose() {
    root.removeEventListener("pointerdown", onPointerDown);
    document.removeEventListener("keydown", onKeyDown);
    root.remove();
  }
  return { show, hide, setContent, dispose };
}

/** Poll while the active session changes; ignores stale responses. */
export function watchSessionState(
  host: ExtensionHostBridge,
  refresh: (sessionId: string) => Promise<void>,
): () => void {
  let stopped = false;
  let current = "";
  let inFlight = 0;
  const run = () => {
    const session = host.getSessionId?.() ?? "";
    if (!session || !host.readCommand) {
      if (current) {
        current = "";
        void refresh("");
      }
      return;
    }
    if (session === current) return;
    current = session;
    const token = ++inFlight;
    void refresh(session).catch(() => {
      if (!stopped && token === inFlight) void refresh(session).catch(() => {});
    });
  };
  document.addEventListener("rpi-web-session-change", run);
  const timer = window.setInterval(run, 1000);
  run();
  return () => {
    stopped = true;
    document.removeEventListener("rpi-web-session-change", run);
    window.clearInterval(timer);
  };
}

export function readBranch(
  host: ExtensionHostBridge,
  customTypes: string[],
): Promise<Record<string, unknown>[]> {
  if (!host.readCommand) return Promise.resolve([]);
  return host
    .readCommand<{ entries?: Record<string, unknown>[] }>("get_session_branch", {
      customTypes,
      order: "oldestFirst",
    })
    .then((data) =>
      Array.isArray(data?.entries) ? data.entries : [],
    );
}
