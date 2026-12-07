/**
 * Transcript rows.
 *
 * Native messages are not flat text: an assistant turn can carry thinking blocks
 * and tool calls, and tool results arrive as their own messages. Rendering them
 * as two parallel arrays (messages + tools) loses both the order and the empty
 * assistant turns, so everything is projected into one ordered row list instead.
 */

import type { MessageKey } from "./i18n";
import type { SeqEvent } from "./api";
import { isAskTool } from "./ask";
import { isGoalTool } from "./goalTool";
import { goalNoticeOf, goalWaitOf, type GoalNotice, type GoalWait } from "./goalWait";

function snapshotMessageKey(message: unknown): string | null {
  if (!message || typeof message !== "object") return null;
  const record = message as Record<string, unknown>;
  if (
    typeof record.timestamp !== "number" ||
    !Number.isFinite(record.timestamp)
  )
    return null;
  const stable = (value: unknown): unknown => {
    if (Array.isArray(value)) return value.map(stable);
    if (value && typeof value === "object")
      return Object.fromEntries(
        Object.entries(value)
          .filter(([key]) => key !== "webTiming")
          .sort(([a], [b]) => a.localeCompare(b))
          .map(([key, item]) => [key, stable(item)]),
      );
    return value;
  };
  const { entryId: _entryId, ...native } = record;
  return JSON.stringify(stable(native));
}

/** Native history can already contain messages completed during snapshot I/O. */
export function eventsAfterSnapshot(
  messages: unknown[],
  events: { seq: number; event: SeqEvent }[],
) {
  const committed = new Set(
    messages.map(snapshotMessageKey).filter((key) => key !== null),
  );
  const results = new Set(
    messages
      .filter(
        (value) =>
          !!value &&
          typeof value === "object" &&
          (value as Record<string, unknown>).role === "toolResult",
      )
      .map((value) => (value as Record<string, unknown>).toolCallId)
      .filter((id): id is string => typeof id === "string" && id.length > 0),
  );
  const segments = new Map<string, number[]>();
  const redundant = new Set<number>();
  events.forEach(({ event }, index) => {
    if (
      !["message_start", "message_update", "message_end"].includes(event.type)
    )
      return;
    const message = event.message as Record<string, unknown> | undefined;
    const role = String(message?.role ?? "");
    if (role === "toolResult" && event.type === "message_end") {
      if (
        typeof message?.toolCallId === "string" &&
        results.has(message.toolCallId)
      )
        redundant.add(index);
      return;
    }
    if (role !== "assistant" && role !== "user") return;
    const segment =
      event.type === "message_start" ? [] : (segments.get(role) ?? []);
    segment.push(index);
    segments.set(role, segment);
    const key = snapshotMessageKey(message);
    if (event.type === "message_end") {
      if (key && committed.has(key))
        segment.forEach((item) => redundant.add(item));
      segments.delete(role);
    }
  });
  return events.filter(
    ({ event }, index) =>
      !redundant.has(index) &&
      !(
        event.type.startsWith("tool_execution_") &&
        results.has(String(event.toolCallId ?? ""))
      ),
  );
}

export interface ImageBlock {
  data?: string;
  mimeType?: string;
  url?: string;
  alt?: string;
}

export function imageBlocksOf(value: unknown): ImageBlock[] {
  if (!value || typeof value !== "object") return [];
  const content = (value as Record<string, unknown>).content;
  if (!Array.isArray(content)) return [];
  const images: ImageBlock[] = [];
  for (const block of content) {
    if (!block || typeof block !== "object") continue;
    const item = block as Record<string, unknown>;
    if (item.type === "image_url" && item.image_url && typeof item.image_url === "object") {
      const url = (item.image_url as Record<string, unknown>).url;
      if (typeof url === "string") images.push({ url });
      continue;
    }
    if (item.type !== "image") continue;
    const data = typeof item.data === "string" ? item.data : undefined;
    if (data) images.push({
      data,
      mimeType: typeof item.mimeType === "string" ? item.mimeType : undefined,
      alt: typeof item.alt === "string" ? item.alt : undefined,
    });
  }
  return images;
}

export interface ToolTiming {
  elapsedMs: number;
  running: boolean;
  receivedAt: number;
}

export function toolTiming(value: unknown): ToolTiming | undefined {
  if (!value || typeof value !== "object") return;
  const timing = value as Record<string, unknown>;
  if (
    typeof timing.elapsedMs !== "number" ||
    !Number.isFinite(timing.elapsedMs) ||
    timing.elapsedMs < 0
  )
    return;
  return {
    elapsedMs: timing.elapsedMs,
    running: timing.running === true,
    receivedAt: performance.now(),
  };
}

export function elapsedMs(timing: ToolTiming): number {
  return (
    timing.elapsedMs +
    (timing.running ? Math.max(0, performance.now() - timing.receivedAt) : 0)
  );
}

export function stopToolTimers(rows: Row[]): Row[] {
  return rows.map((row) =>
    row.kind === "tool" && row.timing?.running
      ? {
          ...row,
          status: "error",
          timing: {
            ...row.timing,
            elapsedMs: elapsedMs(row.timing),
            running: false,
          },
        }
      : row,
  );
}

const SHELL_TOOLS = new Set([
  "bash",
  "shell",
  "sh",
  "zsh",
  "run_command",
  "exec",
  "powershell",
  "pwsh",
]);

/** Shell tools render as a command card instead of a generic JSON call. */
export function isShellTool(name: string): boolean {
  return SHELL_TOOLS.has(name.trim().toLowerCase());
}

const COMMAND_KEYS = ["command", "cmd", "script"] as const;
const COMMAND_KEY_SET = new Set<string>(COMMAND_KEYS);

/** Split shell arguments into the command line and its scalar extras. */
export function shellCommand(args: unknown): {
  command: string;
  meta: string;
} {
  if (typeof args === "string") return { command: args.trim(), meta: "" };
  if (!args || typeof args !== "object" || Array.isArray(args))
    return { command: "", meta: "" };
  const record = args as Record<string, unknown>;
  let command = "";
  for (const key of COMMAND_KEYS) {
    const value = record[key];
    if (typeof value === "string" && value.trim()) {
      command = value;
      break;
    }
  }
  const meta = Object.entries(record)
    .filter(
      ([key, value]) =>
        !COMMAND_KEY_SET.has(key) &&
        (typeof value === "string" ||
          typeof value === "number" ||
          typeof value === "boolean") &&
        String(value).trim().length > 0,
    )
    .map(([key, value]) => `${key}=${String(value)}`)
    .join(" · ");
  return { command, meta };
}

const ANSI_ESCAPE = /\u001b\[[0-?]*[ -/]*[@-~]/g;

/** Terminal output is plain text: drop colour codes and normalise newlines. */
export function stripAnsi(text: string): string {
  return text.replace(ANSI_ESCAPE, "").replace(/\r\n/g, "\n");
}

function blocksToText(value: unknown): string {
  if (!Array.isArray(value)) return "";
  return value
    .map((block) =>
      block && typeof block === "object"
        ? String((block as Record<string, unknown>).text ?? "")
        : typeof block === "string"
          ? block
          : "",
    )
    .filter((text) => text.length > 0)
    .join("\n");
}

function toolResultRecord(result: unknown): Record<string, unknown> | null {
  if (typeof result !== "string") {
    return result && typeof result === "object"
      ? (result as Record<string, unknown>)
      : null;
  }
  if (!result.trimStart().startsWith("{")) return null;
  try {
    const parsed = JSON.parse(result) as Record<string, unknown> | null;
    if (
      parsed &&
      Array.isArray(parsed.content) &&
      ("details" in parsed || "usage" in parsed || "terminate" in parsed)
    ) {
      return parsed;
    }
  } catch {
    // Plain tool text can contain JSON-like output.
  }
  return null;
}

/** Extract text blocks without rendering the native tool result envelope. */
export function readOutput(result: unknown): string | null {
  const record = toolResultRecord(result);
  if (!record) return typeof result === "string" ? result : null;
  if (Array.isArray(record.content)) {
    const text = blocksToText(record.content);
    return text || null;
  }
  for (const key of ["text", "output", "result"]) {
    if (typeof record[key] === "string") return record[key] as string;
  }
  return null;
}
export function toolResultSummaryKind(name: string) {
  const tool = name.trim().toLowerCase().replace(/^functions\./, "");
  if (["ls", "list", "list_files", "list_directory"].includes(tool)) return "directory";
  if (["rg", "grep", "glob", "find", "search", "search_files", "file_search", "websearch", "web_search"].includes(tool)) return "search";
  if (["fetch", "webfetch", "web_fetch", "http_get", "open_url"].includes(tool)) return "page";
}

export function toolResultMetadata(
  name: string,
  kind: NonNullable<ReturnType<typeof toolResultSummaryKind>>,
  result: unknown,
): { key: "toolEntryCount" | "toolMatchCount"; count: number } | { key: "toolHttpStatus"; code: number } | undefined {
  const record = toolResultRecord(result);
  const details = toolResultRecord(record?.details);
  const number = (...keys: string[]) => {
    for (const key of keys) {
      const value = details?.[key] ?? record?.[key];
      if (typeof value === "number" && Number.isSafeInteger(value) && value >= 0) return value;
    }
  };
  if (kind === "page") {
    const code = number("statusCode", "status_code", "httpStatus", "http_status", "status");
    return code !== undefined && code >= 100 && code <= 599
      ? { key: "toolHttpStatus", code }
      : undefined;
  }

  const key = kind === "directory" ? "toolEntryCount" : "toolMatchCount";
  const total = kind === "directory"
    ? number("totalEntries", "total_entries")
    : number("totalMatches", "total_matches");
  if (total !== undefined) return { key, count: total };
  if (
    details?.truncation || details?.entry_limit_reached || details?.entryLimitReached ||
    details?.match_limit_reached || details?.matchLimitReached
  ) return;
  const count = kind === "directory"
    ? number("entryCount", "entry_count")
    : number("matchCount", "match_count");
  if (count !== undefined) return { key, count };

  // Native ls prints one item per line. Grep uses ':' for matches and '-' for
  // context. Other tools may print prose or arbitrary command output.
  const tool = name.trim().toLowerCase().replace(/^functions\./, "");
  const text = readOutput(result)?.trim();
  if (!text) return;
  if (tool === "ls") {
    if (text === "(empty directory)") return { key, count: 0 };
    if (/\n\s*\n/.test(text)) return;
    return { key, count: text.split(/\r?\n/).length };
  }
  if (tool !== "rg" && tool !== "grep") return;
  if (text === "No matches found") return { key, count: 0 };
  const lines = text.split(/\r?\n/);
  const match = /^.+?:[1-9]\d*:/;
  const context = /^(?:.+?-[1-9]\d*-|--$)/;
  if (lines.every((line) => match.test(line) || context.test(line))) {
    const count = lines.filter((line) => match.test(line)).length;
    if (count > 0) return { key, count };
  }
}

export function shellResult(result: unknown) {
  const record = toolResultRecord(result);
  const details = toolResultRecord(record?.details);
  const exitCode = [
    record?.exitCode,
    record?.exit_code,
    record?.code,
    details?.exit_code,
  ].find(
    (code): code is number =>
      typeof code === "number" && Number.isInteger(code),
  );
  const stderr = typeof record?.stderr === "string" && !!record.stderr.trim();
  const streams = [record?.stdout, record?.stderr].filter(
    (value): value is string => typeof value === "string" && !!value.trim(),
  );
  let text = streams.length
    ? streams.join("\n")
    : readOutput(record ?? result) ?? "";
  if (!text.trim() && result != null && !Array.isArray(record?.content)) {
    try {
      text = typeof result === "object"
        ? JSON.stringify(result, null, 2)
        : String(result);
    } catch {
      text = String(result);
    }
  }
  const output = stripAnsi(text).replace(/\n+$/, "");
  return { output: output.trim() ? output : "", exitCode, stderr };
}

const planNodeMarks = {
  " ": "pending",
  "~": "running",
  x: "done",
  "!": "failed",
  "-": "skipped",
} as const;

type PlanNodeStatus = (typeof planNodeMarks)[keyof typeof planNodeMarks];

export interface PlanNode {
  id: string;
  status: PlanNodeStatus;
  deps: string[];
  task?: string;
}

export const isPlanTool = (name: string) =>
  name.trim().toLowerCase().replace(/^functions\./, "") === "plan";

export type PlanInfo =
  | { kind: "outline"; plan: string; outline: string[]; active: boolean }
  | { kind: "graph"; nodes: PlanNode[]; done: number };

function planGraphFromDetails(details: unknown): PlanNode[] | undefined {
  if (!details || typeof details !== "object" || !("nodes" in details) ||
    !Array.isArray(details.nodes)) return;
  const nodes: PlanNode[] = [];
  for (const value of details.nodes) {
    if (!value || typeof value !== "object") return;
    const { id, status, deps = [], task } = value;
    if (
      typeof id !== "string" || !id.trim() ||
      !Object.values(planNodeMarks).includes(status) ||
      !Array.isArray(deps) || !deps.every((dep) => typeof dep === "string")
    ) return;
    nodes.push({ id, status, deps, task: typeof task === "string" ? task : undefined });
  }
  return nodes;
}

function planGraphFromText(text: string): PlanNode[] | undefined {
  const [heading, ...lines] = text.trim().split(/\r?\n/);
  if (heading === "plan is empty" && lines.length === 0) return [];
  const counts = /^(\d+)\/(\d+) done$/.exec(heading);
  if (!counts || Number(counts[2]) !== lines.length) return;
  const nodes: PlanNode[] = [];
  for (const line of lines) {
    const match = /^\[([ ~x!\-])\] (.+?) (pending|running|done|failed|skipped)(?: deps=\[(.*)\])?$/.exec(line);
    if (!match || planNodeMarks[match[1] as keyof typeof planNodeMarks] !== match[3]) return;
    nodes.push({
      id: match[2],
      status: match[3] as PlanNodeStatus,
      deps: match[4] ? match[4].split(",") : [],
    });
  }
  if (Number(counts[1]) === nodes.filter((node) => node.status === "done").length) return nodes;
}

function outlineFromMarkdown(plan: string): string[] {
  const lines = plan.split("\n");
  const list: string[] = [];
  const headings: string[] = [];
  for (const line of lines) {
    const item = line.match(/^\s*(?:[-*+]\s+|\d+\.\s+)(.+)$/);
    if (item) list.push(item[1].trim());
    const heading = line.match(/^\s*#{1,3}\s+(.+)$/);
    if (heading) headings.push(heading[1].trim());
    if (list.length >= 10) break;
  }
  return (list.length > 0 ? list : headings).slice(0, 10);
}

/** Extract a structured plan from a `plan` tool call or its result. */
export function planInfo(args: unknown, result: unknown): PlanInfo | null {
  let plan = "";
  let outline: string[] = [];
  let active = false;
  const read = (value: unknown) =>
    value && typeof value === "object"
      ? (value as Record<string, unknown>)
      : null;
  const res = toolResultRecord(result);
  const details = res?.details;
  const nodes = planGraphFromDetails(details) ?? planGraphFromText(readOutput(result) ?? "");
  if (nodes) {
    return { kind: "graph", nodes, done: nodes.filter((node) => node.status === "done").length };
  }
  if (details && typeof details === "object") {
    const record = details as Record<string, unknown>;
    if (record.kind === "plan") {
      if (typeof record.plan === "string") plan = record.plan;
      if (Array.isArray(record.outline))
        outline = record.outline.filter(
          (item): item is string => typeof item === "string",
        );
      active = record.active === true;
    }
  }
  if (!plan && res && Array.isArray(res.content)) {
    plan = blocksToText(res.content);
  }
  if (!plan && typeof result === "string") plan = result;
  if (!plan) {
    const argObj = read(args);
    if (argObj && typeof argObj.plan === "string") plan = argObj.plan;
  }
  if (!plan.trim()) return null;
  if (outline.length === 0) outline = outlineFromMarkdown(plan);

  // A plain leading list already appears in the outline. Rich Markdown and
  // lists only partly represented by the outline keep their full source body.
  const lines = plan.replace(/^(?:[ \t]*\r?\n)+/, "").split(/\r?\n/);
  const leadingItems = lines.slice(0, outline.length);
  const rest = lines.slice(outline.length);
  const body = rest.join("\n").replace(/^(?:[ \t]*\r?\n)+/, "");
  if (
    outline.length > 0 &&
    leadingItems.length === outline.length &&
    leadingItems.every((line, index) => {
      const item = line.match(/^([-*+]|\d+\.) +([^*_~\[\]<>\x60\\]+)$/);
      return item?.[2].trim() === outline[index] &&
        (item[1].length === 1 || item[1] === String(index + 1) + ".");
    }) &&
    (rest.length === 0 || rest.every((line) => !line.trim()) ||
      (rest[0].trim() === "" && !/^\s*(?:[-*+]|\d+\.)\s/.test(body)))
  ) {
    plan = body;
  }
  return { kind: "outline", plan, outline, active };
}

export interface TodoItem {
  text: string;
  done: boolean;
  inProgress: boolean;
}

export interface TodoInfo {
  items: TodoItem[];
  done: number;
  total: number;
}

/** Native list results may hide completed items; their header counts the whole list. */
export const isTodoTool = (name: string) =>
  name
    .trim()
    .toLowerCase()
    .replace(/^functions\./, "") === "todo";

export function todoInfo(result: unknown): TodoInfo | null {
  let text = "";
  if (typeof result === "string") text = result;
  else if (result && typeof result === "object") {
    const record = result as Record<string, unknown>;
    if (Array.isArray(record.content)) text = blocksToText(record.content);
    else if (typeof record.text === "string") text = record.text;
  }
  text = text.trim();
  if (!text) return null;
  if (text === "No todos") return { items: [], done: 0, total: 0 };
  const items: TodoItem[] = [];
  for (const line of text.split("\n")) {
    const match = line.match(
      /^\s*\[([\u2713\u2714xX\u2022 ])\]\s*(?:#\d+:\s*)?(.+)$/,
    );
    if (match) {
      const mark = match[1];
      items.push({
        done: /[\u2713\u2714xX]/.test(mark),
        inProgress: mark === "\u2022",
        text: match[2].trim(),
      });
    }
  }
  const visibleDone = items.filter((item) => item.done).length;
  const firstLine = text.split("\n", 1)[0].trim();
  const summary = firstLine.match(/^(\d+)\/(\d+) completed$/);
  if (summary) {
    const done = Number(summary[1]);
    const total = Number(summary[2]);
    if (
      Number.isSafeInteger(done) &&
      Number.isSafeInteger(total) &&
      done <= total &&
      done >= visibleDone &&
      total - done >= items.length - visibleDone &&
      (items.length > 0 || text === firstLine)
    )
      return { items, done, total };
  }
  // Older tool results may contain only checklist lines, without a global header.
  return items.length ? { items, done: visibleDone, total: items.length } : null;
}

type EditLine = {
  kind: "remove" | "add" | "context";
  text: string;
};

export interface EditInfo {
  path: string;
  edits: EditLine[][];
}

function editLines(text: unknown, kind: EditLine["kind"]): EditLine[] {
  return typeof text === "string" && text
    ? text.replace(/\r\n/g, "\n").replace(/\n$/, "").split("\n")
        .map((line) => ({ kind, text: line }))
    : [];
}

function editsFromPatch(patch: string): EditInfo["edits"] {
  const edits: EditInfo["edits"] = [];
  let hunk: EditLine[] | undefined;
  for (const line of patch.replace(/\r\n/g, "\n").split("\n")) {
    if (/^@@ -\d+(?:,\d+)? \+\d+(?:,\d+)? @@/.test(line)) {
      hunk = [];
      edits.push(hunk);
    } else if (hunk && line[0] === "-") {
      hunk.push({ kind: "remove", text: line.slice(1) });
    } else if (hunk && line[0] === "+") {
      hunk.push({ kind: "add", text: line.slice(1) });
    } else if (hunk && line[0] === " ") {
      hunk.push({ kind: "context", text: line.slice(1) });
    } else if (hunk && line === "\\ No newline at end of file") {
      hunk.push({ kind: "context", text: line });
    }
  }
  return edits.filter((hunk) => hunk.some((line) => line.kind !== "context"));
}

/** Prefer the actual native patch, with an argument preview while it is unavailable. */
export function editInfo(
  name: string,
  args: unknown,
  result?: unknown,
): EditInfo | null {
  if (name !== "write" && name !== "edit") return null;
  const input =
    args && typeof args === "object" && !Array.isArray(args)
      ? (args as Record<string, unknown>)
      : undefined;
  const target = input?.path ?? input?.filePath;
  const path = typeof target === "string" ? target : "";
  const details = toolResultRecord(toolResultRecord(result)?.details);
  if (typeof details?.patch === "string") {
    const edits = editsFromPatch(details.patch);
    if (edits.length > 0) {
      const patchPath = details.patch.match(/^\+\+\+ ([^\t\r\n]+)/m)?.[1];
      return {
        path: path || (patchPath === "/dev/null" ? "" : patchPath ?? ""),
        edits,
      };
    }
  }
  if (!input) return null;

  if (name === "write") {
    const added = editLines(input.content, "add");
    return added.length ? { path, edits: [added] } : null;
  }

  const edits: EditInfo["edits"] = [];
  if (Array.isArray(input.edits)) {
    for (const edit of input.edits) {
      if (!edit || typeof edit !== "object") continue;
      const item = edit as Record<string, unknown>;
      edits.push([...editLines(item.oldText, "remove"), ...editLines(item.newText, "add")]);
    }
  } else if (typeof input.oldText === "string" || typeof input.newText === "string") {
    edits.push([...editLines(input.oldText, "remove"), ...editLines(input.newText, "add")]);
  }
  return path || edits.length ? { path, edits } : null;
}

/** Format JSON tool text only when re-encoding preserves its original tokens. */
export function formattedToolJson(text: string): string | undefined {
  if (text.length > 128 * 1024 || !/^\s*[{[]/.test(text)) return undefined;
  try {
    const value: unknown = JSON.parse(text);
    const tokens = text.replace(/("(?:[^"\\]|\\.)*")|\s+/g, "$1");
    if (JSON.stringify(value) === tokens) return JSON.stringify(value, null, 2);
  } catch {
    // Tool output can start with a brace without being valid JSON.
  }
  return undefined;
}

/** Heuristic for tool results that are prose worth rendering as Markdown. */
export function isMarkdownText(text: string): boolean {
  if (/\*\*[^*]+\*\*|__[^_]+__|\[[^\]]+\]\([^)]+\)/.test(text)) return true;
  return /(^|\n)\s*(#{1,6}\s|[-*+]\s|\d+\.\s|```|>\s|\|.*\|)/.test(text);
}

export type ToolStatus = "pending" | "running" | "done" | "error";

export type Row = RowContent & { entryId?: string };

type RowContent =
  | { kind: "boundary"; id: string }
  | { kind: "text"; id: string; role: "user" | "assistant"; text: string }
  | { kind: "image"; id: string; role: "user" | "assistant"; image: ImageBlock }
  | { kind: "thinking"; id: string; text: string }
  | {
      kind: "tool";
      id: string;
      /** Observed native ID only; row IDs may contain synthetic fallbacks. */
      nativeToolCallId?: string;
      name: string;
      args?: unknown;
      result?: unknown;
      images?: ImageBlock[];
      status: ToolStatus;
      timing?: ToolTiming;
    }
  | {
      kind: "note";
      id: string;
      text: string;
      goalWait?: GoalWait;
      goalNotice?: GoalNotice;
      translation?: {
        key: MessageKey;
        values?: Record<string, string | number>;
      };
    };

type Block = Record<string, unknown>;

function blocksOf(message: Record<string, unknown>): Block[] {
  const content = message.content;
  if (!Array.isArray(content)) return [];
  return content.filter(
    (block): block is Block => !!block && typeof block === "object",
  );
}

function textBlocks(message: Record<string, unknown>): string[] {
  const content = message.content;
  if (typeof content === "string") return content.trim() ? [content] : [];
  return blocksOf(message)
    .filter((block) => block.type === "text" && typeof block.text === "string")
    .map((block) => String(block.text))
    .filter((text) => text.trim().length > 0);
}

/** Visible text of a message; thinking and tool calls are projected separately. */
export function textOf(value: unknown): string {
  if (!value || typeof value !== "object") return "";
  return textBlocks(value as Record<string, unknown>).join("\n\n");
}

/** Rows for one assistant message, in block order. */
export function rowsFromAssistant(
  message: Record<string, unknown>,
  prefix: string,
): Row[] {
  const rows: Row[] = [];
  for (const [index, block] of blocksOf(message).entries()) {
    if (block.type === "text" && typeof block.text === "string") {
      if (!block.text.trim()) continue;
      const previous = rows[rows.length - 1];
      if (previous?.kind === "text" && previous.role === "assistant") {
        previous.text = `${previous.text}\n\n${block.text}`;
      } else {
        rows.push({
          kind: "text",
          id: `${prefix}:b${index}`,
          role: "assistant",
          text: block.text,
        });
      }
    } else if (block.type === "image" || block.type === "image_url") {
      const image = imageBlocksOf({ content: [block] })[0];
      if (image) rows.push({ kind: "image", id: `${prefix}:b${index}`, role: "assistant", image });
    } else if (block.type === "thinking") {
      const text =
        typeof block.thinking === "string"
          ? block.thinking
          : typeof block.text === "string"
            ? block.text
            : "";
      if (!text.trim()) continue;
      rows.push({ kind: "thinking", id: `${prefix}:b${index}`, text });
    } else if (block.type === "toolCall") {
      // A streamed tool call only carries its id once it is complete; before
      // that there is nothing to key the row on, and `tool_execution_start`
      // opens the row anyway.
      const callId = typeof block.id === "string" ? block.id : "";
      if (!callId) continue;
      rows.push({
        kind: "tool",
        id: `call-${callId}`,
        nativeToolCallId: callId,
        name: String(block.name ?? "tool"),
        args: block.arguments,
        status: (block.webTiming as { running?: boolean } | undefined)?.running
          ? "running"
          : "pending",
        timing: toolTiming(block.webTiming),
      });
    }
  }
  // The native outcome can follow partial text, thinking or tool calls.
  if (message.stopReason === "error" || message.stopReason === "aborted") {
    rows.push({
      kind: "note",
      id: `${prefix}:outcome`,
      text: typeof message.errorMessage === "string" ? message.errorMessage : "",
      translation: {
        key:
          message.stopReason === "aborted"
            ? "assistantResponseAborted"
            : "assistantResponseFailed",
      },
    });
  }
  return rows;
}

/** Preserve native metadata for cards that need it. */
export function resultOf(message: Record<string, unknown>): unknown {
  const name = String(message.toolName ?? "");
  const details = message.details;
  if (
    details && typeof details === "object" &&
    (isAskTool(name) ||
      isShellTool(name) ||
      isPlanTool(name) ||
      toolResultSummaryKind(name) ||
      ((name === "write" || name === "edit") &&
        typeof (details as Record<string, unknown>).patch === "string") ||
      (isGoalTool(name) && (details as Record<string, unknown>).kind === "goal"))
  )
    return { content: message.content, details };
  const texts = textBlocks(message);
  if (texts.length > 0) return texts.join("\n");
  // An empty or whitespace-only native text block has no visible output.
  // Unrecognized structured blocks still reach the generic renderer.
  if (
    Array.isArray(message.content) &&
    message.content.every(
      (block) => block && typeof block === "object" && block.type === "text",
    )
  )
    return "";
  return (message.content as unknown) ?? "";
}

/** Keep user text IDs compatible while projecting native image blocks too. */
export function rowsFromUser(
  message: unknown,
  prefix: string,
  entryId?: string,
): Row[] {
  const rows: Row[] = [];
  const text = textOf(message);
  if (text)
    rows.push({
      kind: "text",
      id: prefix,
      role: "user",
      text,
      ...(entryId ? { entryId } : {}),
    });
  imageBlocksOf(message).forEach((image, index) => {
    rows.push({ kind: "image", id: `${prefix}:image${index}`, role: "user", image });
  });
  return rows;
}

/**
 * Project a native `get_messages` snapshot into rows, keeping message order and
 * folding each tool result into the row of the call it answers.
 */
export function rowsFromMessages(raw: unknown[]): Row[] {
  const rows: Row[] = [];
  raw.forEach((value, index) => {
    if (!value || typeof value !== "object") return;
    const message = value as Record<string, unknown>;
    const role = String(message.role ?? "assistant");
    // The session entry id makes a row stable across pages and reloads; the
    // index only backs it when a source lacks one (older hosts).
    const key =
      typeof message.entryId === "string" ? message.entryId : `s${index}`;
    const before = rows.length;
    try {
    if (role === "user") {
      rows.push(...rowsFromUser(message, key));
      return;
    }

    if (role === "assistant") {
      rows.push(...rowsFromAssistant(message, key));
      return;
    }

    if (role === "toolResult") {
      const callId = String(message.toolCallId ?? "");
      const id = callId ? `call-${callId}` : `call-${key}`;
      const status: ToolStatus = message.isError ? "error" : "done";
      const existing = rows.findIndex(
        (row) => row.kind === "tool" && row.id === id,
      );
      if (existing >= 0) {
        const row = rows[existing];
        if (row.kind === "tool") {
          rows[existing] = {
            ...row,
            result: resultOf(message),
            images: imageBlocksOf(message),
            status,
            timing: toolTiming(message.webTiming) ?? row.timing,
          };
        }
        // Tool results fold into an earlier card, but their chronological
        // boundary must stay here: a stopped run can end on this result.
        rows.push({ kind: "boundary", id: `${key}:end` });
        return;
      }
      rows.push({
        kind: "tool",
        id,
        nativeToolCallId: typeof message.toolCallId === "string" ? message.toolCallId : undefined,
        name: String(message.toolName ?? "tool"),
        result: resultOf(message),
        images: imageBlocksOf(message),
        status,
        timing: toolTiming(message.webTiming),
      });
      rows.push({ kind: "boundary", id: `${key}:end` });
      return;
    }

    if (role === "compaction") {
      const before = Number(message.tokensBefore ?? 0);
      const kept = Number(message.retainedMessages ?? 0);
      rows.push({
        kind: "note",
        id: `compaction-${key}`,
        text: `Conversation compacted · ${before.toLocaleString()} tokens before, ${kept} messages kept.`,
        translation: {
          key: "compactedMessage",
          values: { before: before.toLocaleString(), kept },
        },
      });
      return;
    }

    // `custom` covers injected notices such as an automatic continue.
    const text = textOf(value);
    if (text) {
      const goalWait = goalWaitOf(message, text);
      const goalNotice = goalWait ? undefined : goalNoticeOf(message, text);
      rows.push({ kind: "note", id: key, text, goalWait, goalNotice });
    }
    } finally {
      // Multiple projected blocks share one native entry. The footer goes
      // after its last row, never after every text/tool/image block.
      if (typeof message.entryId === "string") {
        for (let n = before; n < rows.length; n++) rows[n].entryId = message.entryId;
      }
    }
  });
  return rows;
}

export function prependRows(older: Row[], current: Row[]): Row[] {
  const merged = [...older];
  for (const row of current) {
    const existing = merged.findIndex(
      (candidate) =>
        candidate.kind === "tool" &&
        row.kind === "tool" &&
        candidate.id === row.id,
    );
    if (existing < 0) {
      if (!merged.some((candidate) => candidate.id === row.id))
        merged.push(row);
      continue;
    }
    const candidate = merged[existing];
    if (candidate.kind !== "tool" || row.kind !== "tool") continue;
    merged[existing] = {
      ...candidate,
      nativeToolCallId: row.nativeToolCallId ?? candidate.nativeToolCallId,
      name: row.name !== "tool" ? row.name : candidate.name,
      args: row.args ?? candidate.args,
      result: row.result ?? candidate.result,
      images: row.images ?? candidate.images,
      timing: row.timing ?? candidate.timing,
      entryId: row.result !== undefined ? row.entryId ?? candidate.entryId
        : candidate.result !== undefined ? candidate.entryId ?? row.entryId : row.entryId ?? candidate.entryId,
      status:
        row.status === "error" || row.status === "done"
          ? row.status
          : candidate.status,
    };
  }
  return merged;
}

/** Replace the rows a live tool row would be rendered from. */
export function upsertTool(
  rows: Row[],
  id: string,
  patch: {
    nativeToolCallId?: string;
    name?: string;
    args?: unknown;
    result?: unknown;
    images?: ImageBlock[];
    status?: ToolStatus;
    timing?: ToolTiming;
  },
): Row[] {
  const rowId = `call-${id}`;
  const index = rows.findIndex(
    (row) => row.kind === "tool" && row.id === rowId,
  );
  if (index < 0) {
    return [
      ...rows,
      {
        kind: "tool",
        id: rowId,
        nativeToolCallId: patch.nativeToolCallId,
        name: patch.name ?? "tool",
        args: patch.args,
        result: patch.result,
        images: patch.images,
        status: patch.status ?? "running",
        timing: patch.timing,
      },
    ];
  }
  const next = [...rows];
  const row = next[index];
  if (row.kind === "tool") {
    next[index] = {
      ...row,
      nativeToolCallId: patch.nativeToolCallId ?? row.nativeToolCallId,
      name: patch.name ?? row.name,
      args: patch.args ?? row.args,
      result: patch.result ?? row.result,
      images: patch.images ?? row.images,
      status: patch.status ?? row.status,
      timing: patch.timing ?? row.timing,
    };
  }
  return next;
}

/** Drop every row produced by one streaming assistant message. */
export function withoutPrefix(rows: Row[], prefix: string): Row[] {
  return rows.filter((row) => !row.id.startsWith(`${prefix}:`));
}
