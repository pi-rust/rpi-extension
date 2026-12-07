import { Timer } from "lucide-react";
import { useEffect, useState } from "react";
import type { RunTiming } from "./api";
import { translate, type Language } from "./i18n";

function useLiveRunElapsed(running: boolean, startedAt?: number) {
  const [clock, setClock] = useState<{ observedAt: number; now: number }>();
  useEffect(() => {
    if (!running) {
      setClock(undefined);
      return;
    }
    const observedAt = Date.now();
    const observedTick = performance.now();
    const now = () => observedAt + (performance.now() - observedTick);
    setClock({ observedAt, now: observedAt });
    const interval = window.setInterval(
      () => setClock({ observedAt, now: now() }),
      1000,
    );
    return () => window.clearInterval(interval);
  }, [running]);

  return clock ? Math.max(0, clock.now - (startedAt ?? clock.observedAt)) : 0;
}

function formatRunDuration(milliseconds: number, language: Language) {
  const seconds = Math.floor(milliseconds / 1000);
  const h = Math.floor(seconds / 3600),
    m = Math.floor(seconds / 60) % 60,
    s = seconds % 60;
  return language === "zh"
    ? [h ? `${h} 小时` : "", m ? `${m} 分` : "", `${s} 秒`]
        .filter(Boolean)
        .join(" ")
    : [h ? `${h}h` : "", m ? `${m}m` : "", `${s}s`].filter(Boolean).join(" ");
}

export function LiveRunElapsed({
  startedAt,
  language,
}: {
  startedAt?: number;
  language: Language;
}) {
  const elapsed = useLiveRunElapsed(true, startedAt);
  const duration = formatRunDuration(elapsed, language);
  const title = translate(
    language,
    startedAt === undefined ? "runElapsedObserved" : "runElapsedLive",
  );
  return (
    <span
      className="run-live-elapsed"
      title={title}
      aria-label={translate(language, "runElapsedCurrent", { duration })}
    >
      <Timer size={12} aria-hidden="true" />
      {startedAt === undefined ? `≈${duration}` : duration}
    </span>
  );
}

export function RunElapsed({
  timing,
  language,
}: {
  timing: RunTiming;
  language: Language;
}) {
  const duration = formatRunDuration(timing.elapsedMs, language);
  const label = translate(language, "workedFor", { duration });
  return (
    <div
      className={`run-elapsed run-${timing.outcome}`}
      data-run-id={timing.runId}
      data-entry-id={timing.finalEntryId}
    >
      <span className="run-elapsed-line" aria-hidden="true" />
      <span
        className="run-elapsed-label"
        title={translate(language, "runElapsedSource")}
      >
        <Timer size={12} aria-hidden="true" />
        {label}
        {timing.outcome !== "completed" && (
          <span className="run-elapsed-outcome">
            {" "}
            ·{" "}
            {translate(
              language,
              timing.outcome === "aborted"
                ? "toolRunAborted"
                : timing.outcome === "failed"
                  ? "toolRunFailed"
                  : "toolRunDeclined",
            )}
          </span>
        )}
      </span>
      <span className="run-elapsed-line" aria-hidden="true" />
    </div>
  );
}
