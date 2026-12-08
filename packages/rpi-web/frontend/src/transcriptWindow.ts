import { prependRows, rowsFromMessages, type Row } from "./transcript";

export type TranscriptWindow = {
  firstId?: string | null;
  hasMore?: boolean;
  messages: unknown[];
};

export type EarlierTranscriptPage = {
  rows: Row[];
  firstId: string;
  hasMore: boolean;
};

function entryId(message: unknown): string | undefined {
  const id = (message as { entryId?: unknown } | null)?.entryId;
  return typeof id === "string" && id ? id : undefined;
}

export function previewTranscriptWindow(
  preview: Pick<TranscriptWindow, "messages" | "hasMore">,
): TranscriptWindow {
  return { ...preview, firstId: entryId(preview.messages[0]) };
}

/** Reuse only the history before an entry shared with the new native window. */
export function retainEarlierTranscript(
  previous: TranscriptWindow | undefined,
  earlier: EarlierTranscriptPage | null,
  incoming: TranscriptWindow,
): EarlierTranscriptPage | null {
  const firstId = incoming.firstId;
  if (!incoming.hasMore || !firstId) return null;

  const overlap =
    previous?.messages.findIndex((message) => entryId(message) === firstId) ??
    -1;
  if (previous && overlap === 0) return earlier;
  if (previous && overlap > 0) {
    const cursor = earlier ? earlier.firstId : previous.firstId;
    if (!cursor) return null;
    return {
      rows: prependRows(
        earlier?.rows ?? [],
        rowsFromMessages(previous.messages.slice(0, overlap)),
      ),
      firstId: cursor,
      hasMore: earlier?.hasMore ?? Boolean(previous.hasMore),
    };
  }

  const earlierOverlap =
    earlier?.rows.findIndex((row) => row.entryId === firstId) ?? -1;
  if (!earlier || earlierOverlap <= 0) return null;
  return { ...earlier, rows: earlier.rows.slice(0, earlierOverlap) };
}
