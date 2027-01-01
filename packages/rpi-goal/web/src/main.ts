/**
 * Goal toolbar status for rpi-web.
 *
 * Reads the current session's `goal-state` custom entry through the bounded
 * read-only bridge and renders status, notes and budget progress. Goal mode's
 * lifecycle stays with `/goal` and the native tools.
 */
import type { ExtensionHostBridge } from "@rpi/web-extension-sdk";
import {
  GOAL_ICON,
  createStatusOverlay,
  el,
  ensureStyles,
  readBranch,
  tr,
  watchSessionState,
} from "./shared";

interface Goal {
  title?: unknown;
  status?: unknown;
  notes?: unknown;
  maxTurns?: unknown;
  turnsUsed?: unknown;
  tokenBudget?: unknown;
  tokensUsed?: unknown;
  deadlineMs?: unknown;
}

interface GoalsState {
  active?: Goal | null;
  archived?: Goal[];
}

const STATUS_LABELS: Record<string, [string, string]> = {
  active: ["进行中", "active"],
  paused: ["已暂停", "paused"],
  blocked: ["受阻", "blocked"],
  waiting: ["等待中", "waiting"],
  usage_limited: ["用量受限", "usage limited"],
  budget_limited: ["预算受限", "budget limited"],
  complete: ["已完成", "complete"],
};

function statusLabel(host: ExtensionHostBridge, status: string): string {
  const pair = STATUS_LABELS[status];
  if (!pair) return status;
  return tr(host, pair[0], pair[1]);
}

function shortBadge(status: string): string {
  switch (status) {
    case "active":
      return "●";
    case "paused":
      return "‖";
    case "waiting":
      return "…";
    case "blocked":
      return "!";
    case "complete":
      return "✓";
    default:
      return "○";
  }
}

function parseGoals(raw: unknown): GoalsState {
  if (!raw || typeof raw !== "object") return {};
  const row = raw as Record<string, unknown>;
  const active =
    row.active && typeof row.active === "object" ? (row.active as Goal) : null;
  const archived = Array.isArray(row.archived)
    ? row.archived.slice(-10).filter((item): item is Goal => Boolean(item && typeof item === "object"))
    : [];
  return { active, archived };
}

function budgetLine(host: ExtensionHostBridge, goal: Goal): string {
  const parts: string[] = [];
  const turnsUsed = typeof goal.turnsUsed === "number" ? goal.turnsUsed : 0;
  if (typeof goal.maxTurns === "number") {
    parts.push(tr(host, `轮次 ${turnsUsed}/${goal.maxTurns}`, `turns ${turnsUsed}/${goal.maxTurns}`));
  } else {
    parts.push(tr(host, `轮次 ${turnsUsed}（不限）`, `turns ${turnsUsed} (unlimited)`));
  }
  if (typeof goal.tokenBudget === "number") {
    parts.push(
      tr(
        host,
        `令牌 ${goal.tokensUsed ?? 0}/${goal.tokenBudget}`,
        `tokens ${goal.tokensUsed ?? 0}/${goal.tokenBudget}`,
      ),
    );
  }
  if (typeof goal.deadlineMs === "number") {
    const left = goal.deadlineMs - Date.now();
    parts.push(
      left <= 0
        ? tr(host, "时间已到", "time is up")
        : tr(host, `剩余 ${Math.ceil(left / 60000)} 分钟`, `${Math.ceil(left / 60000)} min left`),
    );
  }
  return parts.join(" · ");
}

export function register(host: ExtensionHostBridge) {
  ensureStyles("/extensions/rpi-goal/ui/style.css");
  const overlay = createStatusOverlay(
    host,
    "goal",
    tr(host, "Goal · 当前会话", "Goal · Current session"),
  );
  const disposeToolbar = host.registerToolbar({
    id: "goal-status",
    title: tr(host, "查看当前会话的 Goal 执行情况", "View current Goal progress"),
    icon: GOAL_ICON,
    order: 11,
    onPress: () => {
      overlay.show();
      void refresh(host.getSessionId?.() ?? "");
    },
  });

  let sessionShown = "";
  async function refresh(sessionId: string) {
    sessionShown = sessionId;
    if (!sessionId || !host.readCommand) {
      host.setToolbarBadge?.("goal-status", "");
      overlay.setContent(
        el(
          "p",
          "rpi-ext-panel-empty",
          tr(host, "当前没有打开的会话。", "No active session."),
        ),
      );
      return;
    }
    const entries = await readBranch(host, ["goal-state"]);
    if (sessionShown !== sessionId) return;
    const goals = parseGoals(entries[entries.length - 1]?.data);
    const active = goals.active;
    const status = typeof active?.status === "string" ? active.status : "";
    host.setToolbarBadge?.("goal-status", status ? shortBadge(status) : "");

    const content = el("div", "rpi-ext-goal");
    if (!active) {
      content.appendChild(
        el(
          "p",
          "rpi-ext-panel-empty",
          tr(
            host,
            "当前会话没有活动目标。用 /goal <目标> 启动。",
            "No active goal. Start one with /goal <objective>.",
          ),
        ),
      );
    } else {
      content.appendChild(
        el(
          "h3",
          "rpi-ext-goal-title",
          typeof active.title === "string" ? active.title : "(untitled)",
        ),
      );
      content.appendChild(
        el(
          "p",
          `rpi-ext-goal-status is-${status || "unknown"}`,
          status ? statusLabel(host, status) : "unknown",
        ),
      );
      const notes = typeof active.notes === "string" ? active.notes.trim() : "";
      content.appendChild(
        el(
          "p",
          "rpi-ext-goal-notes",
          notes || tr(host, "（无备注）", "(no notes)"),
        ),
      );
      content.appendChild(el("p", "rpi-ext-panel-summary", budgetLine(host, active)));
    }
    if (goals.archived.length) {
      content.appendChild(
        el(
          "p",
          "rpi-ext-goal-archived",
          tr(host, `历史目标：${goals.archived.length}`, `Archived: ${goals.archived.length}`),
        ),
      );
    }
    content.appendChild(
      el(
        "p",
        "rpi-ext-panel-hint",
        tr(
          host,
          "只读概览；使用 /goal status、/goal pause 或 /goal resume 管理目标。",
          "Read-only overview; use /goal status, /goal pause or /goal resume to manage it.",
        ),
      ),
    );
    overlay.setContent(content);
  }

  const stopWatching = watchSessionState(host, (sessionId) => refresh(sessionId));
  return () => {
    stopWatching();
    disposeToolbar();
    overlay.dispose();
  };
}
