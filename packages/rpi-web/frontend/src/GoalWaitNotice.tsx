import { ChevronRight, Hourglass } from "lucide-react";
import { translate, type Language } from "./i18n";
import type { GoalWait } from "./goalWait";
import "./goal-wait-notice.css";

export function GoalWaitNotice({
  wait,
  language,
}: {
  wait: GoalWait;
  language: Language;
}) {
  const { title, reason, group } = wait;
  return (
    <details className="transcript-note goal-wait-notice muted">
      <summary>
        <Hourglass size={13} aria-hidden="true" />
        <span className="goal-wait-status">
          {translate(language, "goalWaiting")}
        </span>
        <span className="goal-wait-title" title={title}>
          {title}
        </span>
        {group && <span className="goal-wait-count">×{group.count}</span>}
        <ChevronRight className="tool-chevron" size={14} aria-hidden="true" />
      </summary>
      <div className="goal-wait-details">
        <p>{title}</p>
        {group && group.reasons.length > 1 ? (
          <ul>
            {group.reasons.map((item) => (
              <li key={item}>{item}</li>
            ))}
          </ul>
        ) : (
          <p>{reason}</p>
        )}
      </div>
    </details>
  );
}
