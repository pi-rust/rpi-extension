/**
 * Public contract for rpi-web UI extensions.
 *
 * The host owns layout, density, theme and focus styles. Extensions export
 * `register(host)` and claim host-owned UI slots; they never edit host CSS or
 * mount into host-owned DOM containers.
 */

/** Composer dock slots visible at the top-left of the composer. */
export type ComposerSlotId =
  | "composer-1"
  | "composer-2"
  | "composer-3"
  | "composer-4";

export interface SlotRegistration {
  /** Preferred slot among composer-1..4; omitted entries fill the next free slot. */
  slot?: ComposerSlotId;
  /** Stable id unique within the registering extension. */
  id?: string;
  /** Accessible title for the host-rendered button. */
  title: string;
  /** Lower order sorts first (defaults to registration order). */
  order?: number;
  /**
   * Fill the host-owned button (icon, aria attributes, listeners) and optionally
   * return a cleanup called when the host unloads the slot.
   */
  mount: (button: HTMLButtonElement) => void | (() => void);
}

export interface SettingsSectionRegistration {
  /** Stable id unique within the registering extension. */
  id: string;
  title: string;
  description?: string;
  order?: number;
  /** Render the plugin settings form into the host-owned container. */
  render: (container: HTMLElement) => void | (() => void);
}

export interface ToolbarRegistration {
  /** Stable id unique within the registering extension. */
  id: string;
  title: string;
  /** Inline SVG markup for the button icon. */
  icon: string;
  /** Optional short label shown next to the icon, e.g. "2/5". */
  badge?: string;
  /** Lower order sorts first (defaults to registration order). */
  order?: number;
  onPress: () => void;
}

export type ExtensionRegister = (
  host: ExtensionHostBridge,
) => void | (() => void) | Promise<void | (() => void)>;

/**
 * Host bridge passed to `register(host)`. `apiVersion` is the contract version;
 * the host currently provides version 1. Optional members are feature-detected
 * at runtime so extensions stay compatible with older hosts.
 */
export interface ExtensionHostBridge {
  apiVersion: 1;
  /** Extension name, matching `manifest.json` and the `/extensions/<name>` mount. */
  name: string;
  title?: string;
  version?: string;
  /** Base path for the extension's HTTP API, e.g. `/api/v1/extensions/web-voice`. */
  apiPrefix?: string;
  /** Composer textarea element, or null when unavailable. */
  getElement: () => HTMLTextAreaElement | null;
  getDraft: () => string;
  setDraft: (value: string) => void;
  isDisabled: () => boolean;
  isMobile: () => boolean;
  /** Show a transient host notification. */
  note: (message: string) => void;
  /** Active session id, or null before a session is open. */
  getSessionId?: () => string | null;
  /**
   * Read-only native command call for the active session. The host enforces
   * its replay-safe command allowlist; extensions must not use this to mutate
   * the transcript or bypass approval flows.
   */
  readCommand?: <T = Record<string, unknown>>(
    type: string,
    payload?: Record<string, unknown>,
  ) => Promise<T>;
  registerSlot: (registration: SlotRegistration) => () => void;
  registerSettingsSection: (
    registration: SettingsSectionRegistration,
  ) => () => void;
  registerToolbar: (registration: ToolbarRegistration) => () => void;
  /**
   * Replace a toolbar button's short badge on subsequent state updates.
   * The host owns the badge element and styles; pass an empty string to clear.
   */
  setToolbarBadge?: (id: string, badge?: string) => void;
}

/**
 * Optional legacy global registration entry point. Prefer exporting `register`
 * from the module; `__RPI_WEB_EXTENSIONS__` is supported for compatibility.
 */
export interface Window {
  __RPI_WEB_EXTENSIONS__?: Record<string, { register: ExtensionRegister }>;
}

/** Manifest shipped as `manifest.json` in the installed web assets directory. */
export interface WebExtensionManifest {
  /** ASCII alphanumeric, `-` or `_`, at most 64 characters. */
  name: string;
  version?: string;
  title?: string;
  /** Local UI entry path under `/extensions/<name>/`. Defaults to `/extensions/<name>/ui.js`. */
  ui?: string;
  /** Static assets base path. Defaults to `/extensions/<name>`. */
  assetsPrefix?: string;
  /** HTTP API base path. Defaults to `/api/v1/extensions/<name>`. */
  apiPrefix?: string;
  /** Advertised capability identifiers. */
  capabilities?: string[];
}
