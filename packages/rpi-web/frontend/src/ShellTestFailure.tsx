import { CircleAlert } from "lucide-react";
import { translate, type Language } from "./i18n";

/** Recognize Playwright's assertion report without interpreting arbitrary logs. */
export function playwrightFailure(output: string) {
  if (!/^\s*Running \d+ tests? using \d+ workers?\s*$/m.test(output)) return;
  const failed = /^\s*([1-9]\d*) failed(?: \([^\n]*\))?\s*$/m.exec(output);
  const assertion = /^\s*Expected:\s*([^\n]+)\n\s*Received:\s*([^\n]+)/m.exec(
    output,
  );
  if (!failed || !assertion) return;
  return {
    count: failed[1],
    expected: assertion[1].trim(),
    actual: assertion[2].trim(),
    location:
      /^\s*at (?:[^\n]*?\()?([^\s()]+\.(?:spec|test)\.[cm]?[jt]sx?:\d+(?::\d+)?)\)?\s*$/m.exec(
        output,
      )?.[1],
  };
}

export function ShellTestFailure({
  result,
  language,
}: {
  result: NonNullable<ReturnType<typeof playwrightFailure>>;
  language: Language;
}) {
  return (
    <section className="shell-test-failure">
      <h4>
        <CircleAlert size={12} aria-hidden="true" />
        {translate(language, "shellTestsFailed", { count: result.count })}
      </h4>
      <dl>
        <div>
          <dt>{translate(language, "shellExpected")}</dt>
          <dd>{result.expected}</dd>
        </div>
        <div>
          <dt>{translate(language, "shellActual")}</dt>
          <dd>{result.actual}</dd>
        </div>
      </dl>
      {result.location && <code>{result.location}</code>}
    </section>
  );
}
