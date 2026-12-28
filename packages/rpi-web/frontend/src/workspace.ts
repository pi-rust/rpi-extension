import type { Capabilities } from "./api";

/** Normalize legacy observers here. No UI control implicitly grants a route. */
export function workspaceFeatures(caps: Capabilities | null) {
  const attached = caps?.desktopAttached === true;
  const managed = attached && caps.workspaceAccessV1 === "manage";
  const liveOnly = attached && !managed;
  const preview = attached && caps.workspaceAccessV1 === "preview";
  const actions = new Set(
    (caps?.supportedActions ?? []).filter((action) =>
      !liveOnly || (preview && ["files", "git_diff"].includes(action)),
    ),
  );
  return {
    attached,
    liveOnly,
    create: Boolean(caps) && !liveOnly,
    composer: !liveOnly && (!attached || caps.supportedCommands.includes("prompt")),
    speech: !liveOnly,
    diagnostics: !liveOnly,
    resources: !attached,
    // Desktop owns restoration of a shared host's previous model and thinking level.
    restoreRuntime: !attached,
    actions,
    livePrompt: liveOnly && caps.desktopLivePrompt === true,
    images: !attached || actions.has("files"),
    projectManagement: !attached && actions.has("session_organization"),
    sessionTags: !attached,
    savedPreview: !attached,
    toolStreams: !attached,
    sessionPush: !liveOnly && caps?.sessionPush === true,
    sessionWebSocket: !liveOnly && caps?.sessionWebSocket === true,
  };
}
