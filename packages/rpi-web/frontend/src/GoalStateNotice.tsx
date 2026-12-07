import {
  Check,
  ChevronRight,
  CircleAlert,
  Hourglass,
  Pause,
  RotateCcw,
  Target,
} from "lucide-react";
import type { GoalNotice } from "./goalWait";
import { translate, type Language } from "./i18n";

export function GoalStateNotice({
  notice,
  language,
}: {
  notice: GoalNotice;
  language: Language;
}) {
  const { detail, label, title, tone } = notice;
  const stateIcon = {
    goalPaused: Pause,
    goalContinuation: RotateCcw,
    goalResumed: RotateCcw,
  } as Partial<Record<GoalNotice["label"], typeof Target>>;
  const Icon =
    stateIcon[label] ??
    {
      neutral: Target,
      waiting: Hourglass,
      success: Check,
      attention: CircleAlert,
    }[tone];
  const heading = (
    <>
      <Icon size={13} aria-hidden="true" />
      <span className="goal-state-label">{translate(language, label)}</span>
      {title && <span className="goal-state-title">{title}</span>}
    </>
  );
  if (!detail)
    return (
      <p className="transcript-note goal-state-notice" data-tone={tone}>
        {heading}
      </p>
    );
  return (
    <details className="transcript-note goal-state-notice" data-tone={tone}>
      <summary>
        {heading}
        <ChevronRight className="tool-chevron" size={14} aria-hidden="true" />
      </summary>
      <div className="goal-state-detail">
        <p>{detail}</p>
      </div>
    </details>
  );
}
