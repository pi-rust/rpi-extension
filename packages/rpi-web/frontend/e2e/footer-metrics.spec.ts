import { expect, test } from "@playwright/test";
import {
  FOOTER_METRICS_STORAGE_KEY,
  normalizeFooterMetrics,
  restoreSessionWork,
} from "../src/footerMetrics";

// Pure helpers: the browser-local preference that decides which composer
// readouts are shown. Native values stay untouched.

test("only known readouts survive, in canonical order and without duplicates", () => {
  expect(
    normalizeFooterMetrics(["cached", "cache", "output", "input", "cached"]),
  ).toEqual(["input", "output", "cached", "cache"]);
  // An unknown or legacy value cannot add a readout the footer cannot render.
  expect(normalizeFooterMetrics(["cache", "tokens"])).toEqual(["cache"]);
  // Hiding every readout is a real choice, not a reset to the default.
  expect(normalizeFooterMetrics([])).toEqual([]);
  // A malformed record falls back to the full default row, which is the
  // historical one: cache hit, context and session work.
  expect(normalizeFooterMetrics("cache")).toEqual(["cache", "context", "work"]);
  expect(normalizeFooterMetrics(null)).toEqual(["cache", "context", "work"]);
});

test("a stored record cannot add an unknown readout or lose the canonical order", () => {
  // A record written by an older build may name a readout this build cannot
  // render; it must be dropped instead of reaching the footer as a blank span.
  expect(normalizeFooterMetrics(["work", "context", "cache"])).toEqual([
    "cache",
    "context",
    "work",
  ]);
  expect(normalizeFooterMetrics(["work"])).toEqual(["work"]);
  expect(normalizeFooterMetrics(["context", "cost"])).toEqual(["context"]);
  // Non-string members are ignored rather than coerced.
  expect(normalizeFooterMetrics([1, null, "cache"])).toEqual(["cache"]);
});

test("the storage key is the one the composer reads", () => {
  // The UI test asserts the persisted record by key; keep them one constant.
  expect(FOOTER_METRICS_STORAGE_KEY).toBe("rpi-web-footer-metrics");
});

test("a preference saved while session work was gone regains it once", () => {
  // Rows written between the readout's removal (2026-12-08) and its return
  // (#498) cannot hold an explicit choice about it; without the restore the
  // stale row shadows the new default forever and the footer keeps losing
  // the time readout after every upgrade.
  expect(restoreSessionWork(["cache", "context"])).toEqual([
    "cache",
    "context",
    "work",
  ]);
  expect(restoreSessionWork([])).toEqual(["work"]);
  // A row that already carries the readout stays untouched.
  expect(restoreSessionWork(["work"])).toEqual(["work"]);
  expect(restoreSessionWork(["context", "work", "cache"])).toEqual([
    "cache",
    "context",
    "work",
  ]);
  // The restore keeps the canonical order and drops nothing else.
  expect(restoreSessionWork(["tools", "cache"])).toEqual([
    "cache",
    "work",
    "tools",
  ]);
});
