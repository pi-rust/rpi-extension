import { translate, type Language } from "./i18n";
import {
  fileToolKind,
  isShellTool,
  toolResultSummaryKind,
  type Row,
} from "./transcript";

export const TOOL_MESSAGE_GROUPING_KEY = "rpi-web-group-tool-messages";

type ToolRow = Extract<Row, { kind: "tool" }>;

export type ToolMessageGroup = {
  kind: "tool-message-group";
  id: string;
  rows: Row[];
  tools: ToolRow[];
};

const summaryKeys = {
  read: "toolGroupRead",
  write: "toolGroupWrite",
  edit: "toolGroupEdit",
  search: "toolGroupSearch",
  directory: "toolGroupList",
  page: "toolGroupFetch",
  command: "toolGroupCommand",
  delegation: "toolGroupDelegation",
  other: "toolGroupOther",
} as const;

type GroupAction = keyof typeof summaryKeys;

function groupAction(name: string): GroupAction {
  const tool = name
    .trim()
    .toLowerCase()
    .replace(/^functions\./, "");
  if (isShellTool(tool)) return "command";
  if (["delegate_task", "subagent", "dispatch"].includes(tool))
    return "delegation";
  return fileToolKind(name) ?? toolResultSummaryKind(tool) ?? "other";
}

export function summarizeToolGroup(tools: ToolRow[], language: Language) {
  const counts = new Map<GroupAction, number>();
  for (const row of tools) {
    const action = groupAction(row.name);
    counts.set(action, (counts.get(action) ?? 0) + 1);
  }
  const actions = [...counts];
  const visibleActions = actions.slice(0, 2);
  const describe = (items: typeof actions) =>
    items.map(([action, count]) => translate(language, summaryKeys[action], { count })).join(" · ");
  return {
    label: describe(visibleActions),
    fullLabel: describe(actions),
    remaining: actions.slice(2).reduce((total, [, count]) => total + count, 0),
  };
}

// Keep thinking between calls in chronological order. Trailing thinking and
// the run footer stay outside the disclosure until another tool is observed.
export function groupToolMessages(
  rows: Row[],
  runFooters: ReadonlyMap<string, unknown>,
): (Row | ToolMessageGroup)[] {
  const blocks: (Row | ToolMessageGroup)[] = [];
  let group: ToolMessageGroup | undefined;
  let intervening: Row[] = [];
  for (const row of rows) {
    if (row.kind === "tool") {
      if (!group) {
        group = { kind: "tool-message-group", id: row.id, rows: [], tools: [] };
        blocks.push(group);
      }
      group.rows.push(...intervening, row);
      group.tools.push(row);
      intervening = [];
      if (runFooters.has(row.id)) group = undefined;
    } else if (
      group &&
      (row.kind === "thinking" || row.kind === "boundary") &&
      !runFooters.has(row.id)
    ) {
      intervening.push(row);
    } else {
      blocks.push(...intervening, row);
      intervening = [];
      group = undefined;
    }
  }
  blocks.push(...intervening);
  return blocks;
}
