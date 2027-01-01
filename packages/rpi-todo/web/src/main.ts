/**
 * To Do toolbar status for rpi-web.
 *
 * Reads the current session's `todo-state` custom entry through the bounded
 * read-only bridge and renders a compact checklist overlay. It never mutates
 * the transcript; task edits stay with the `todo` tool and model workflow.
 */
import type { ExtensionHostBridge } from "@rpi/web-extension-sdk";
import {
  createStatusOverlay,
  el,
  ensureStyles,
  readBranch,
  TODO_ICON,
  tr,
  watchSessionState,
} from "./shared";

interface TodoItem {
  id: number;
  text: string;
  done: boolean;
  inProgress: boolean;
}

function parseTodos(raw: unknown): TodoItem[] {
  const data = (raw ?? {}) as Record<string, unknown>;
  if (!Array.isArray(data.todos)) return [];
  return data.todos.slice(0, 200).flatMap((item) => {
    if (!item || typeof item !== "object") return [];
    const row = item as Record<string, unknown>;
    const text = typeof row.text === "string" ? row.text.trim() : "";
    if (!text) return [];
    const done =
      row.done === true || row.status === "completed" || row.status === "done";
    const inProgress = !done && row.status === "in_progress";
    return [
      {
        id: typeof row.id === "number" ? row.id : 0,
        text: text.slice(0, 2000),
        done,
        inProgress,
      },
    ];
  });
}

export function register(host: ExtensionHostBridge) {
  ensureStyles("/extensions/rpi-todo/ui/style.css");
  const title = tr(host, "查看当前会话的 To Do 进展", "View current To Do progress");
  const overlay = createStatusOverlay(
    host,
    "todo",
    tr(host, "To Do · 当前会话", "To Do · Current session"),
  );
  const disposeToolbar = host.registerToolbar({
    id: "todo-status",
    title,
    icon: TODO_ICON,
    order: 10,
    onPress: () => {
      overlay.show();
      void refresh(host.getSessionId?.() ?? "");
    },
  });

  let sessionShown = "";
  async function refresh(sessionId: string) {
    sessionShown = sessionId;
    if (!sessionId || !host.readCommand) {
      host.setToolbarBadge?.("todo-status", "");
      overlay.setContent(
        el(
          "p",
          "rpi-ext-panel-empty",
          tr(host, "当前没有打开的会话。", "No active session."),
        ),
      );
      return;
    }
    const entries = await readBranch(host, ["todo-state"]);
    if (sessionShown !== sessionId) return;
    const latest = entries[entries.length - 1];
    const todos = parseTodos(latest?.data);
    const done = todos.filter((item) => item.done).length;
    host.setToolbarBadge?.("todo-status", todos.length ? `${done}/${todos.length}` : "");

    const content = el("div", "rpi-ext-todo");
    content.appendChild(
      el(
        "p",
        "rpi-ext-panel-summary",
        tr(host, `已完成 ${done} / ${todos.length} 项`, `${done} of ${todos.length} completed`),
      ),
    );
    if (!todos.length) {
      content.appendChild(
        el(
          "p",
          "rpi-ext-panel-empty",
          tr(
            host,
            "当前会话还没有任务。让助手使用 todo 工具添加任务。",
            "No tasks yet. Ask the assistant to use the todo tool.",
          ),
        ),
      );
    } else {
      const list = el("ul", "rpi-ext-todo-list");
      for (const item of todos) {
        const row = el(
          "li",
          `rpi-ext-todo-item${item.done ? " is-done" : item.inProgress ? " is-progress" : ""}`,
        );
        row.appendChild(
          el(
            "span",
            "rpi-ext-todo-mark",
            item.done ? "✓" : item.inProgress ? "•" : "○",
          ),
        );
        row.appendChild(el("span", "rpi-ext-todo-text", item.text));
        list.appendChild(row);
      }
      content.appendChild(list);
    }
    overlay.setContent(content);
  }

  const stopWatching = watchSessionState(host, (sessionId) => refresh(sessionId));
  return () => {
    stopWatching();
    disposeToolbar();
    overlay.dispose();
  };
}
