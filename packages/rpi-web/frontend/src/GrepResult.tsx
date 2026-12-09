import { Fragment } from "react";

type Match = { number: string; text: string; context: boolean; gap: boolean };

export function parseGrepOutput(text: string) {
  const lines = text.replace(/(?:\r?\n)+$/, "").split(/\r?\n/);
  // The native tool puts limit and truncation notices after a blank line.
  const end = lines.at(-1);
  const notice =
    lines.at(-2) === "" && end?.startsWith("[") && end.endsWith("]")
      ? lines.splice(-2).at(-1)
      : undefined;
  const groups: { path: string; lines: Match[] }[] = [];
  let gap = false;
  let matched = false;
  for (const line of lines) {
    if (line === "--") {
      gap = true;
      continue;
    }
    const parsed = /^(.+?)([:\-])([1-9]\d*)\2(.*)$/.exec(line);
    if (!parsed) return null;
    const [, path, separator, number, text] = parsed;
    const context = separator === "-";
    if (!context) matched = true;
    const match = { number, text, context, gap };
    const previous = groups.at(-1);
    if (previous?.path === path) previous.lines.push(match);
    else groups.push({ path, lines: [match] });
    gap = false;
  }
  return matched ? { groups, notice } : null;
}

export function GrepResult({
  result,
  query,
}: {
  result: NonNullable<ReturnType<typeof parseGrepOutput>>;
  query: string;
}) {
  return (
    <div className="grep-result">
      {result.groups.map(({ path, lines }, index) => (
        <section key={index} className="grep-result-file">
          <code className="grep-result-path">{path}</code>
          {lines.map((match, index) => (
            <div
              key={index}
              className="grep-result-line"
              data-context={match.context}
              data-gap={match.gap}
            >
              <span className="grep-result-number">{match.number}</span>
              <code>
                {match.context || !query
                  ? match.text
                  : match.text.split(query).map((part, index) => (
                      <Fragment key={index}>
                        {index > 0 && <mark>{query}</mark>}
                        {part}
                      </Fragment>
                    ))}
              </code>
            </div>
          ))}
        </section>
      ))}
      {result.notice && <p className="grep-result-notice">{result.notice}</p>}
    </div>
  );
}
