import type { MessageKey } from "./i18n";
import { goalStateLabel } from "./goalTool";
import { hasGoalDispatchEnvelope, isGoalDispatchPrompt } from "./queueKind";

export interface GoalWait {
  title: string;
  reason: string;
}

function fields(value: unknown): Record<string, unknown> | undefined {
  return value && typeof value === "object" && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : undefined;
}

function nativeGoal(message: Record<string, unknown>) {
  if (message.role !== "custom") return;
  const data = fields(message.data);
  if ((message.customType ?? data?.customType) !== "goal") return;
  const details = fields(message.details ?? data?.details);
  const goalId = details?.goalId;
  const title = details?.title;
  if (
    typeof goalId !== "string" ||
    !goalId ||
    typeof title !== "string" ||
    !title
  )
    return;
  const state =
    typeof details?.status === "string" ? details.status : undefined;
  return { goalId, title, state };
}

export function goalWaitOf(
  message: Record<string, unknown>,
  text: string,
): GoalWait | undefined {
  const goal = nativeGoal(message);
  if (!goal) return;
  const { title } = goal;
  const prefix = `⏳ Goal waiting: ${title}. `;
  if (!text.startsWith(prefix)) return;
  const reason = text.slice(prefix.length).trim();
  if (reason) return { title, reason };
}

export type GoalNotice = {
  title?: string;
  label: MessageKey;
  tone: "neutral" | "waiting" | "success" | "attention";
  detail?: string;
};

export function goalDispatchNotice(text: string): GoalNotice | undefined {
  const [heading] = text.split("\n", 1);
  const resumed =
    /^(?:The user explicitly resumed the (?:active|paused|blocked|waiting|usage_limited|budget_limited|complete) goal\. Continue working toward it\.|The goal was waiting for an external event and the user resumed it\. Recheck that external state before continuing\.)$/.test(
      heading,
    ) && hasGoalDispatchEnvelope(text);
  if (!resumed && !isGoalDispatchPrompt(text)) return;
  const objective = text
    .split("\n<goal_objective>\n", 2)[1]
    ?.split("\n</goal_objective>\n", 1)[0]
    ?.split("\nNotes:\n", 1)[0]
    ?.replace(/&(amp|lt|gt);/g, (entity) => {
      return { "&amp;": "&", "&lt;": "<", "&gt;": ">" }[entity] ?? entity;
    })
    .trim();
  return {
    label: resumed
      ? "goalResumed"
      : heading === "Work on the active goal until it is complete."
        ? "goalKickoff"
        : "goalContinuation",
    title: objective || undefined,
    tone: "neutral",
    detail: text,
  };
}

const statusPrefix: Record<string, string> = {
  active: "🎯 Active goal",
  paused: "⏸️ Paused goal",
  blocked: "⛔ Blocked goal",
  waiting: "⏳ Waiting goal",
  usage_limited: "🔌 Usage-limited goal",
  budget_limited: "⛔ Budget-limited goal",
  complete: "✅ Goal completed",
};

export function goalNoticeOf(
  message: Record<string, unknown>,
  text: string,
): GoalNotice | undefined {
  const goal = nativeGoal(message);
  if (!goal) return;
  const { title, state } = goal;
  if (text.startsWith(`✅ Verifier passed the goal "${title}"`))
    return {
      title,
      label: "goalVerifierPassed",
      tone: "success",
      detail: text,
    };
  if (text.startsWith(`🔁 Verifier rejected the goal "${title}"`))
    return {
      title,
      label: "goalVerifierRejected",
      tone: "attention",
      detail: text,
    };
  if (
    text.startsWith(
      "The active goal objective was updated and supersedes every previous objective.",
    )
  )
    return {
      title,
      label: "goalObjectiveUpdated",
      tone: "neutral",
      detail: text,
    };

  const label = goalStateLabel(state);
  if (!state || !label) return;
  const prefix = statusPrefix[state];
  const fullHeading = `${prefix}: ${title}`;
  const stoppedPrefix = prefix.split(" ", 1)[0] + " goal — ";
  if (
    text !== fullHeading &&
    !text.startsWith(fullHeading + ".") &&
    !text.startsWith(fullHeading + " — ") &&
    !(text.startsWith(stoppedPrefix) && text.includes(title))
  )
    return;
  const tone =
    state === "complete"
      ? "success"
      : state === "waiting" || state === "paused"
        ? "waiting"
        : state === "active"
          ? "neutral"
          : "attention";
  const detail =
    text === fullHeading || text === fullHeading + "." ? undefined : text;
  return { title, label, tone, detail };
}
