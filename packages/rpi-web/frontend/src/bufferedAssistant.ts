import { roleOf, type SeqEvent } from "./api";
import { rowsFromAssistant, type Row } from "./transcript";

export type BufferedAssistantView = {
  rows: Row[];
  streamingPrefix: string | null;
};

type SequencedEvent = { seq: number; event: SeqEvent };

function assistantFrame(raw: MessageEvent<string>): SequencedEvent | null {
  if (
    raw.type !== "message_start" &&
    raw.type !== "message_update" &&
    raw.type !== "message_end"
  )
    return null;
  try {
    const event = JSON.parse(raw.data) as SeqEvent | null;
    const seq = Number(raw.lastEventId);
    if (
      Number.isSafeInteger(seq) &&
      seq > 0 &&
      event?.type === raw.type &&
      roleOf(event.message) === "assistant"
    )
      return { seq, event };
  } catch {
    // The ordered stream also ignores malformed frames.
  }
  return null;
}

/** Display text and thinking while the authoritative snapshot is in flight. */
export function createBufferedAssistantView() {
  let activePrefix: string | null = null;
  const messages = new Map<string, Row[]>();
  return (raw: MessageEvent<string>): BufferedAssistantView | null => {
    const frame = assistantFrame(raw);
    if (!frame) return null;
    const { seq, event } = frame;
    if (event.type === "message_start") activePrefix = `m${seq}`;
    const prefix = activePrefix ?? `restored-${seq}`;
    activePrefix = event.type === "message_end" ? null : prefix;
    const rows = rowsFromAssistant(
      event.message as Record<string, unknown>,
      prefix,
    );
    messages.set(
      prefix,
      rows.filter((row) => row.kind === "text" || row.kind === "thinking"),
    );
    return {
      rows: [...messages.values()].flat(),
      streamingPrefix: activePrefix,
    };
  };
}

/** A frame can reach the browser before the snapshot captures its start cursor. */
export function withBufferedAssistantEvents(
  snapshotEvents: SequencedEvent[],
  buffered: MessageEvent<string>[],
  lastSeq: number,
) {
  if (!buffered.length) return snapshotEvents;
  const events = new Map(snapshotEvents.map((entry) => [entry.seq, entry]));
  for (const raw of buffered) {
    const seq = Number(raw.lastEventId);
    if (seq > lastSeq || events.has(seq)) continue;
    const frame = assistantFrame(raw);
    if (frame) events.set(seq, frame);
  }
  return [...events.values()].sort((a, b) => a.seq - b.seq);
}
