import { translate, type Language } from "./i18n";
import { isDelegationTool } from "./delegation";
import { readOutput, type Row, type ToolStatus } from "./transcript";

function orchestrationTool(name: string) {
  const tool = name
    .trim()
    .toLowerCase()
    .replace(/^functions\./, "");
  if (tool === "dispatch" || tool === "subagent") return tool;
}

/** An unfinished snapshot row carries no live result, even past the replay cursor. */
export function retainToolProgress(restored: Row[], previous: Row[]): Row[] {
  const live = new Map(
    previous.flatMap((row) =>
      row.kind === "tool" &&
      row.status !== "pending" &&
      (isDelegationTool(row.name) || orchestrationTool(row.name))
        ? [[row.id, row] as const]
        : [],
    ),
  );
  return restored.map((row) => {
    if (row.kind !== "tool" || row.status === "done" || row.status === "error")
      return row;
    const progress = live.get(row.id);
    if (!progress) return row;
    return {
      ...row,
      result: progress.result,
      images: progress.images,
      status: progress.status,
      timing: progress.timing ?? row.timing,
    };
  });
}

export function orchestrationProgress(
  name: string,
  status: ToolStatus,
  result: unknown,
  language: Language,
) {
  const tool = name
    .trim()
    .toLowerCase()
    .replace(/^functions\./, "");
  if (tool !== "dispatch" && tool !== "subagent") return undefined;
  const output = readOutput(result)?.trim();
  if (!output) return undefined;
  if (tool === "dispatch" && status === "running") {
    const wave = /^\[dispatch\] running (\d+) node\(s\): (.+)$/.exec(output);
    if (wave) {
      return {
        label: translate(language, "toolDispatchRunning", { count: wave[1] }),
        detail: wave[2],
      };
    }
  }
  if (tool === "dispatch" && status === "done") {
    const finished = /^dispatched (\d+) node\(s\)(?:\r?\n|$)/.exec(output);
    if (finished) {
      return {
        label: translate(language, "toolDispatchComplete", {
          count: finished[1],
        }),
      };
    }
  }
  if (tool === "subagent" && status === "running") {
    const started = /^\[subagent\] running \(role=(.+)\)…$/.exec(output);
    if (started)
      return {
        label: translate(language, "toolSubagentRunning", { role: started[1] }),
      };
  }
  return undefined;
}
