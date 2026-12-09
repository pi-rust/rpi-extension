import { ToolDetailDisclosure } from "./ToolDisclosure";
import { translate, type Language } from "./i18n";

const summaryFields = [
  "status",
  "state",
  "outcome",
  "action",
  "kind",
  "ok",
  "success",
  "statusCode",
  "status_code",
  "exitCode",
  "exit_code",
  "count",
  "total",
  "hasMore",
  "nextAfter",
  "nextOffset",
];

export function StructuredToolResult({
  text,
  language,
}: {
  text: string;
  language: Language;
}) {
  // text is validated and formatted by formattedToolJson before rendering.
  const value = JSON.parse(text) as Record<string, unknown>;
  const facts = summaryFields
    .flatMap((key) => {
      const item = value[key];
      return typeof item === "boolean" ||
        typeof item === "number" ||
        (typeof item === "string" && item.length > 0 && item.length <= 80)
        ? [[key, String(item)] as const]
        : [];
    })
    .slice(0, 8);
  const raw = <pre className="tool-result-pre">{text}</pre>;
  if (!facts.length) return raw;
  return (
    <>
      <dl className="structured-tool-facts">
        {facts.map(([key, item]) => (
          <div key={key}>
            <dt>{key}</dt>
            <dd>{item}</dd>
          </div>
        ))}
      </dl>
      <ToolDetailDisclosure label={translate(language, "toolRawResult")}>
        {raw}
      </ToolDetailDisclosure>
    </>
  );
}
