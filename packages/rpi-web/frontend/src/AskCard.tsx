import { Check, Circle } from "lucide-react";
import type { ReactNode } from "react";
import {
  ToolDetailDisclosure,
  ToolDisclosure,
  ToolOutputPane,
  type ToolExpansion,
} from "./ToolDisclosure";
import { translate, type Language } from "./i18n";
import type { Row } from "./transcript";
import { answerFor, askRaw, type AskInfo } from "./ask";
import "./ask-card.css";

type ToolRow = Extract<Row, { kind: "tool" }>;

/** Historical evidence only. The existing native dialog owns interactive answers. */
export function AskCard({
  row,
  info,
  expansion,
  language,
  timing,
}: {
  row: ToolRow;
  info: AskInfo;
  expansion: ToolExpansion;
  language: Language;
  timing?: ReactNode;
}) {
  const t = (key: Parameters<typeof translate>[1]) => translate(language, key);
  const waiting = row.status === "pending" || row.status === "running";
  const associated = info.questions.map((question) =>
    answerFor(info, question),
  );
  const singleAnswer = info.questions.length === 1 ? associated[0] : undefined;
  const summaryRepeatsAnswer =
    row.status === "done" &&
    !info.cancelled &&
    singleAnswer &&
    [singleAnswer.text, ...singleAnswer.values].some(
      (value) => value.trim() === info.summary.trim(),
    );
  const emptyAnswer = !info.cancelled && !info.summary && !associated.some(Boolean) && (
    <p className="muted ask-empty">{t(waiting ? "askWaiting" : "askNoAnswer")}</p>
  );
  return (
    <ToolDisclosure
      expansion={expansion}
      toolName={row.name}
      action={t("askUser")}
      target={info.questions.map((question) => question.question).join(" · ")}
      targetIsProse
      meta={
        row.status === "done" && !info.cancelled && associated.some(Boolean)
          ? t("askAnswered")
          : undefined
      }
      status={row.status}
      language={language}
      className="ask-card"
      timing={timing}
    >
      <div className="tool-detail ask-detail">
        {info.questions.map((question, index) => {
          const answer = associated[index];
          const otherValues = answer?.values.filter(
            (value) => !question.options.some((option) => option.title === value),
          ) ?? [];
          const comment = answer?.text && !answer.values.includes(answer.text) ? answer.text : "";
          const confirmation = info.confirm ? answer?.confirmed : undefined;
          return (
            <section className="ask-question" key={`${question.id}-${index}`}>
              {question.header && (
                <div className="ask-header">{question.header}</div>
              )}
              <ToolOutputPane title={question.question} headingClassName="ask-prompt">
                {question.context && (
                  <p className="ask-context">{question.context}</p>
                )}
                {question.options.length > 0 && (
                  <ul className="ask-options" aria-label={t("askChoices")}>
                    {question.options.map((option, optionIndex) => {
                      const selected = Boolean(
                        answer?.values.includes(option.title),
                      );
                      return (
                        <li
                          key={optionIndex}
                          className={selected ? "selected" : ""}
                        >
                          <span className="ask-choice-mark" aria-hidden="true">
                            {selected ? <Check size={12} /> : <Circle size={11} /> }
                          </span>
                          <span className="ask-option-copy">
                            <span>
                              {selected && (
                                <span className="sr-only">
                                  {t("askSelected")}
                                  {": "}
                                </span>
                              )}
                              {option.title}
                            </span>
                            {selected && (
                              <span className="ask-selected" aria-hidden="true">{t("askSelected")}</span>
                            )}
                            {option.description && (
                              <small>{option.description}</small>
                            )}
                          </span>
                        </li>
                      );
                    })}
                  </ul>
                )}
                {(confirmation !== undefined || otherValues.length > 0 || comment) && (
                  <div className="ask-answer">
                    <strong>{t("answer")}</strong>
                    {confirmation !== undefined && (
                      <p className="ask-confirmation">
                        {t(confirmation ? "askConfirmed" : "askDeclined")}
                      </p>
                    )}
                    {otherValues.length > 0 && (
                      <ul className="ask-values">
                        {otherValues.map((value, i) => (
                          <li key={i}>{value}</li>
                        ))}
                      </ul>
                    )}
                    {comment && <p className="ask-answer-text">{comment}</p>}
                  </div>
                )}
                {info.questions.length === 1 && emptyAnswer}
              </ToolOutputPane>
            </section>
          );
        })}
        {info.cancelled && <p className="ask-cancelled">{t("askCancelled")}</p>}
        {info.summary && !summaryRepeatsAnswer && (
          <div
            className={`ask-result ${row.status === "error" ? "ask-error" : ""}`}
          >
            <strong>{t("output")}</strong>
            <p>{info.summary}</p>
          </div>
        )}
        {info.questions.length !== 1 && emptyAnswer}
        <ToolDetailDisclosure label={t("askRaw")} className="ask-raw">
          <pre>{askRaw(row)}</pre>
        </ToolDetailDisclosure>
      </div>
    </ToolDisclosure>
  );
}
