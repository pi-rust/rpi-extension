export interface GoalWait {
  goalId: string;
  title: string;
  reason: string;
  group?: { count: number; reasons: string[] };
}

/** Read a native Goal notice after its custom type has been checked. */
export function goalWaitOf(
  message: Record<string, unknown>,
  text: string,
): GoalWait | undefined {
  const data = message.data as { details?: unknown } | undefined;
  const details = (message.details ?? data?.details) as
    { goalId?: unknown; title?: unknown } | undefined;
  const goalId = details?.goalId;
  const title = details?.title;
  if (
    typeof goalId !== "string" ||
    !goalId ||
    typeof title !== "string" ||
    !title
  )
    return;
  const prefix = `⏳ Goal waiting: ${title}. `;
  if (!text.startsWith(prefix)) return;
  const reason = text.slice(prefix.length).trim();
  if (reason) return { goalId, title, reason };
}
