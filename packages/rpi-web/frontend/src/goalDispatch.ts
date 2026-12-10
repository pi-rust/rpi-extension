import { hasGoalDispatchEnvelope } from "./queueKind";

export interface GoalDispatchNotice {
  label: "goalKickoff" | "goalResumed" | "goalVerificationRetry";
  title?: string;
}

export function isNativeGoalMessage(message: Record<string, unknown>): boolean {
  const data = message.data as { customType?: unknown } | undefined;
  return (
    message.role === "custom" &&
    (message.customType ?? data?.customType) === "goal"
  );
}

export function goalDispatchNotice(
  text: string,
): GoalDispatchNotice | undefined {
  const [heading] = text.split("\n", 1);
  let label: GoalDispatchNotice["label"];
  if (heading === "Work on the active goal until it is complete.") {
    label = "goalKickoff";
  } else if (
    /^(?:The user explicitly resumed the (?:active|paused|blocked|waiting|usage_limited|budget_limited|complete) goal\. Continue working toward it\.|The goal was waiting for an external event and the user resumed it\. Recheck that external state before continuing\.)$/.test(
      heading,
    )
  ) {
    label = "goalResumed";
  } else if (
    heading.startsWith(
      "The completion claim for the active goal was reviewed by an external verifier and rejected.",
    )
  ) {
    label = "goalVerificationRetry";
  } else {
    return;
  }
  if (!hasGoalDispatchEnvelope(text)) return;
  const title = text
    .split("\n<goal_objective>\n", 2)[1]
    ?.split("\n</goal_objective>\n", 1)[0]
    ?.split("\nNotes:\n", 1)[0]
    ?.replace(/&(amp|lt|gt);/g, (entity) => {
      return { "&amp;": "&", "&lt;": "<", "&gt;": ">" }[entity] ?? entity;
    })
    .trim();
  return { label, title: title || undefined };
}
