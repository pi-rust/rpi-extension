import type { MessageKey } from "./i18n";

type FooterMetricLabels = { label: MessageKey; shortLabel?: MessageKey };

export const FOOTER_METRICS = [
  "input",
  "output",
  "cached",
  "cache",
  "context",
  "work",
  "total",
  "tools",
  "runs",
] as const;
export type FooterMetric = (typeof FOOTER_METRICS)[number];

export const FOOTER_METRIC_LABELS: Record<FooterMetric, FooterMetricLabels> = {
  input: { label: "inputTokens" },
  output: { label: "outputTokens" },
  cached: { label: "cachedTokens" },
  cache: { label: "cacheHit" },
  context: { label: "context" },
  work: { label: "sessionWork" },
  total: { label: "totalTokens", shortLabel: "footerTotal" },
  tools: { label: "footerLoadedToolCalls", shortLabel: "toolCalls" },
  runs: { label: "footerRunCount", shortLabel: "footerRuns" },
};

export type FooterMetricPreference = FooterMetric[];

const STORAGE_KEY = "rpi-web-footer-metrics";
// Session work left the footer on 2026-12-08 and returned on 2026-12-15 (#498).
// While it was gone the metric was not configurable at all, so a preference
// saved in between cannot hold an explicit choice about it: those rows must
// gain the readout back instead of silently shadowing the new default.
// Once the user explicitly removes session work, this marker records that
// dismissal so later reads honor it.
const WORK_REMOVAL_KEY = "rpi-web-footer-metrics-work-removed";
// Cache hit and context are cheap reads the page already has. Session work is
// the readout the footer shipped with and users read as "how long did this
// session take": keep it in the default row, but let a stored preference hide
// it or any other readout.
const DEFAULT_PREFERENCE: FooterMetricPreference = ["cache", "context", "work"];
export const FOOTER_METRICS_STORAGE_KEY = STORAGE_KEY;

let fallback: FooterMetricPreference | null = null;
let unpersisted = false;

/**
 * Give a stored preference the session-work readout unless it was explicitly
 * removed. Pure so the migration stays testable without a browser.
 */
export function restoreSessionWork(
  metrics: FooterMetricPreference,
): FooterMetricPreference {
  return normalizeFooterMetrics(
    metrics.includes("work") ? metrics : [...metrics, "work"],
  );
}

function readWorkRemoval(): boolean {
  try {
    return localStorage.getItem(WORK_REMOVAL_KEY) === "1";
  } catch {
    return true;
  }
}

function recordWorkRemoval() {
  try {
    localStorage.setItem(WORK_REMOVAL_KEY, "1");
  } catch {
    /* Optional marker: the next read keeps the readout hidden in memory. */
  }
}

function isMetric(value: unknown): value is FooterMetric {
  return (
    typeof value === "string" &&
    (FOOTER_METRICS as readonly string[]).includes(value)
  );
}

/**
 * Keep only known metrics, in the canonical order, without duplicates.
 *
 * An empty selection is valid and means "no readouts"; the footer still keeps
 * its details jump, so this never hides the only way into the runtime panel.
 */
export function normalizeFooterMetrics(value: unknown): FooterMetricPreference {
  if (!Array.isArray(value)) return [...DEFAULT_PREFERENCE];
  const wanted = new Set(value.filter(isMetric));
  return FOOTER_METRICS.filter((metric) => wanted.has(metric));
}

export function readFooterMetricPreference(): FooterMetricPreference {
  if (unpersisted) return fallback ?? [...DEFAULT_PREFERENCE];
  try {
    const raw = localStorage.getItem(STORAGE_KEY);
    if (raw === null) return [...DEFAULT_PREFERENCE];
    const parsed: unknown = JSON.parse(raw);
    let metrics = normalizeFooterMetrics(parsed);
    if (
      !metrics.includes("work") &&
      // No removal recorded yet: this row predates the readout's return, so it
      // cannot encode an opinion about it. Restore it once and persist the
      // healed row so a stale cache of the old shape cannot resurrect it.
      !readWorkRemoval()
    ) {
      metrics = restoreSessionWork(metrics);
      recordWorkRemoval();
      try {
        localStorage.setItem(STORAGE_KEY, JSON.stringify(metrics));
      } catch {
        unpersisted = true;
      }
    }
    fallback = metrics;
    return metrics;
  } catch {
    return fallback ?? [...DEFAULT_PREFERENCE];
  }
}

export function writeFooterMetricPreference(metrics: FooterMetricPreference) {
  const normalized = normalizeFooterMetrics(metrics);
  fallback = normalized;
  // A written row without session work is an explicit dismissal: record it so
  // the next read does not mistake it for a legacy row and restore the readout.
  if (!normalized.includes("work")) recordWorkRemoval();
  try {
    localStorage.setItem(STORAGE_KEY, JSON.stringify(normalized));
    unpersisted = false;
  } catch {
    unpersisted = true;
    /* Optional preference: the footer keeps its default readouts. */
  }
}
