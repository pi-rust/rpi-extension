import { expect, test } from "@playwright/test";
import { readFileSync } from "node:fs";
import {
  extensionToolPresentation,
  extensionToolTarget,
} from "../src/extensionToolPresentation";

const catalog = JSON.parse(
  readFileSync(
    new URL("../../../rpi-office/catalog/office-catalog.json", import.meta.url),
    "utf8",
  ),
) as { entries: { name: string }[] };

const nativeExtensionTools = [
  "ask_user",
  "background",
  "code_lens",
  "codemode",
  "codegraph_search",
  "codegraph_callers",
  "codegraph_callees",
  "codegraph_impact",
  "codegraph_explore",
  "codegraph_node",
  "codegraph_status",
  "codegraph_files",
  "delegate_task",
  "dispatch",
  "edit",
  "goal",
  "goal_blocked",
  "goal_complete",
  "goal_wait",
  "host",
  "im_message_server",
  "jobs",
  "langfuse_prompt",
  "langfuse_score",
  "langfuse_trace",
  "mcp_request",
  "mcp_call",
  "mcp_list",
  "mcp_resource",
  "mcp_forget",
  "mess_read",
  "mess_send",
  "office_list_documents",
  "permissions",
  "plan",
  "plan_mode_start",
  "plan_mode_complete",
  "rpc_server",
  "rpc_client",
  "search",
  "subagent",
  "todo",
  "webfetch",
  "websearch",
  "workflow",
  "zoom",
];

test("covers every inventoried native extension tool and the Office catalog", () => {
  for (const name of [
    ...nativeExtensionTools,
    ...catalog.entries.map(({ name }) => name),
  ]) {
    const presentation = extensionToolPresentation(name);
    expect(presentation?.icon, name).toBeTruthy();
    expect(
      extensionToolPresentation(`functions.${name.toUpperCase()}`),
      name,
    ).toBe(presentation);
  }
});

test("uses native operation and numeric arguments and matches dynamic tool names", () => {
  expect(
    extensionToolTarget(
      extensionToolPresentation("host"),
      '{"command":{"op":"status"}}',
    ),
  ).toBe("status");
  expect(
    extensionToolTarget(
      extensionToolPresentation("office_powerpoint_read_slide"),
      { slideIndex: 0 },
    ),
  ).toBe("0");
  expect(extensionToolPresentation("mcp__provider__operation")?.group).toBe(
    "connection",
  );
  expect(extensionToolPresentation("custom_extension_tool")).toBeUndefined();
  expect(extensionToolPresentation("__proto__")).toBeUndefined();
});
