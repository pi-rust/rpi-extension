import type { MessageKey } from "./i18n";

const tools = new Set(["goal", "goal_wait", "goal_blocked", "goal_complete"]);

function nativeName(name: string) {
  return name
    .trim()
    .toLowerCase()
    .replace(/^functions\./, "");
}

export function isGoalTool(name: string) {
  return tools.has(nativeName(name));
}

type GoalHeading = { native: string; label: MessageKey };

const goalHeadings = new Map<string, GoalHeading>([
  ["start", { native: "Goal started", label: "goalKickoff" }],
  ["update", { native: "Goal updated", label: "goalObjectiveUpdated" }],
  ["pause", { native: "Goal paused", label: "goalPausedHeading" }],
  ["resume", { native: "Goal resumed", label: "goalResumed" }],
  ["complete", { native: "Goal complete", label: "goalCompleted" }],
  ["limit", { native: "Goal budget updated", label: "goalBudgetUpdated" }],
  ["show", { native: "Current goal", label: "goalCurrent" }],
  ["status", { native: "Current goal", label: "goalCurrent" }],
  ["list", { native: "Goals", label: "goalList" }],
  ["goal_wait", { native: "Goal waiting", label: "goalWaiting" }],
  ["goal_blocked", { native: "Goal blocked", label: "goalBlockedHeading" }],
  ["goal_complete", { native: "Goal complete", label: "goalCompleted" }],
]);

const goalLabels = new Map<string, MessageKey>([
  ["active", "goalActive"],
  ["paused", "goalPaused"],
  ["waiting", "goalWaiting"],
  ["blocked", "goalBlocked"],
  ["usage_limited", "goalUsageLimited"],
  ["budget_limited", "goalBudgetLimited"],
  ["complete", "goalCompleted"],
]);

export function goalStateLabel(status: unknown) {
  return typeof status === "string" ? goalLabels.get(status) : undefined;
}

function record(value: unknown): Record<string, unknown> | undefined {
  return value && typeof value === "object" && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : undefined;
}

function textOf(value: unknown) {
  if (typeof value === "string") return value;
  if (!Array.isArray(value)) return "";
  return value
    .flatMap((block) => {
      const item = record(block);
      return item?.type === "text" && typeof item.text === "string"
        ? [item.text]
        : [];
    })
    .join("\n");
}

function decode(text: string) {
  if (!text.trimStart().startsWith("{")) return undefined;
  try {
    return record(JSON.parse(text));
  } catch {
    return undefined;
  }
}

/** Native ToolResult metadata, or the serialized native envelope carried as text. */
export function goalToolResult(name: string, result: unknown) {
  if (!isGoalTool(name)) return undefined;
  const outer = record(result);
  const content =
    typeof result === "string" ? result : textOf(outer?.content ?? outer?.text);
  const envelope =
    record(outer?.details)?.kind === "goal" ? outer : decode(content);
  const details = record(envelope?.details);
  if (details?.kind !== "goal") return undefined;
  const text = textOf(envelope?.content ?? envelope?.text);
  if (!text.trim()) return undefined;

  const goal = record(details.goal);
  const title = typeof goal?.title === "string" ? goal.title.trim() : undefined;
  const tool = nativeName(name);
  const action =
    tool === "goal" && typeof details.action === "string"
      ? details.action
      : undefined;
  const operation = tool === "goal" ? action : tool;
  const heading = operation ? goalHeadings.get(operation) : undefined;
  const target = [heading && action, title].filter(Boolean).join(" · ");
  const trimmed = text.trimStart();
  const firstHeading = /^##[ \t]+([^\r\n]+)\r?\n(?:[ \t]*\r?\n)*/u.exec(trimmed);
  const nativeHeading = firstHeading?.[1].trim().replace(/^[^\p{L}\p{N}]+/u, "");
  const matchesHeading =
    nativeHeading === heading?.native ||
    (operation === "show" && !goal && nativeHeading === "Goal");
  const body =
    firstHeading && matchesHeading
      ? trimmed.slice(firstHeading[0].length)
      : text;
  const state =
    goal?.status === "active" && record(goal.waiting)
      ? "waiting"
      : goal?.status;
  const label = operation === "list" ? undefined : goalStateLabel(state);
  const resultBody = { target, text: body, heading: heading?.label };
  return label && typeof state === "string"
    ? { ...resultBody, status: state, label }
    : { ...resultBody, status: undefined };
}
