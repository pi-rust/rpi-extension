import type { CSSProperties, ReactNode } from "react";
import { MarkdownBody } from "./MarkdownBody";
import {
  ToolDetailDisclosure,
  ToolDisclosure,
  ToolOutputPane,
  type ToolExpansion,
} from "./ToolDisclosure";
import { translate, valueLabel, type Language, type MessageKey } from "./i18n";
import type { Row } from "./transcript";
import { delegationRaw, type DelegationInfo } from "./delegation";
import "./delegation-card.css";

type ToolRow = Extract<Row, { kind: "tool" }>;

/** Read-only native evidence. No child/session navigation or lifecycle actions. */
export function DelegationCard({
  row,
  info,
  expansion,
  language,
  timing,
}: {
  row: ToolRow;
  info: DelegationInfo;
  expansion: ToolExpansion;
  language: Language;
  timing?: ReactNode;
}) {
  const t = (key: MessageKey) => translate(language, key);
  const waiting = row.status === "pending" || row.status === "running";
  const progress = row.status === "running" ? info.progressPercent : undefined;
  const hasReport = Boolean(info.report.trim());
  const heading = t(
    row.status === "error"
      ? "delegateError"
      : waiting
        ? "delegateProgress"
        : info.structured && hasReport
          ? "delegateReport"
          : "output",
  );
  const progressLabel = t("delegateProgressEstimate");
  const metadata: Array<[MessageKey, string | number | undefined]> = [
    [
      "delegateMaxTurns",
      info.maxTurns === 0 ? t("delegateUnlimitedTurns") : info.maxTurns,
    ],
    [
      "delegateTimeout",
      info.timeoutSeconds === undefined ? undefined : `${info.timeoutSeconds}s`,
    ],
    ["delegateChildId", info.childId || undefined],
    ["delegateSessionId", info.sessionId || undefined],
  ];
  const showExecution =
    hasReport || metadata.some(([, value]) => value !== undefined);
  return (
    <ToolDisclosure
      expansion={expansion}
      toolName={row.name}
      action={t("delegateTask")}
      target={info.task}
      targetIsProse
      meta={
        progress === undefined &&
        Boolean(info.role) && (
          <span className="delegation-summary-role" title={info.role}>
            {info.role}
          </span>
        )
      }
      runningIndicator={
        progress !== undefined && (
          <span
            className="delegation-progress-ring"
            role="progressbar"
            aria-label={progressLabel}
            aria-valuenow={progress}
            title={`${progressLabel} ${progress}%`}
            style={{ "--delegation-progress": `${progress}%` } as CSSProperties}
          >
            <span aria-hidden="true">{progress}%</span>
          </span>
        )
      }
      status={row.status}
      doneLabel={t("delegateCallDone")}
      language={language}
      className="delegation-card"
      timing={timing}
    >
      <div className="tool-detail delegation-detail">
        <ToolOutputPane
          title={heading}
          className={[
            hasReport && "delegation-report",
            row.status === "error" && "delegation-error",
          ]
            .filter(Boolean)
            .join(" ")}
        >
          {progress !== undefined && (
            <div className="delegation-live-progress">
              <div>
                <span>{progressLabel}</span>
                <strong>{progress}%</strong>
              </div>
              <progress value={progress} max={100} aria-hidden="true" />
            </div>
          )}
          {hasReport ? (
            <MarkdownBody text={info.report} language={language} />
          ) : (
            <p className="muted delegation-empty">
              {t(
                info.unknownResult
                  ? "delegateUnknown"
                  : waiting
                    ? "delegateWaiting"
                    : "delegateNoReport",
              )}
            </p>
          )}
        </ToolOutputPane>
        {!showExecution && <p className="delegation-task">{info.task}</p>}
        <dl className="delegation-overview">
          {info.role && (
            <div>
              <dt>{t("delegateRole")}</dt>
              <dd className="delegation-role">{info.role}</dd>
            </div>
          )}
          {info.status && (
            <div>
              <dt>{t("delegateChildStatus")}</dt>
              <dd className="delegation-status">
                {valueLabel(language, info.status)}
              </dd>
            </div>
          )}
          {info.turns !== undefined && (
            <div>
              <dt>{t("delegateTurns")}</dt>
              <dd className="delegation-turns">{info.turns}</dd>
            </div>
          )}
        </dl>
        {info.turnLimited && (
          <p className="delegation-limit">{t("delegateTurnLimit")}</p>
        )}
        {showExecution && (
          <ToolDetailDisclosure
            label={t("delegateExecution")}
            className="delegation-execution"
          >
            <dl>
              <div>
                <dt>{t("delegateTaskLabel")}</dt>
                <dd className="delegation-task">{info.task}</dd>
              </div>
              {metadata
                .filter(([, value]) => value !== undefined)
                .map(([key, value]) => (
                  <div key={key}>
                    <dt>{t(key)}</dt>
                    <dd>{value}</dd>
                  </div>
                ))}
            </dl>
          </ToolDetailDisclosure>
        )}
        <ToolDetailDisclosure
          label={t("delegateRaw")}
          className="delegation-raw"
        >
          <pre>{delegationRaw(row.args, row.result)}</pre>
        </ToolDetailDisclosure>
      </div>
    </ToolDisclosure>
  );
}
