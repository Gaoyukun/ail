import { Highlight } from "prism-react-renderer";
import type { PrismTheme, Token } from "prism-react-renderer";
import type { CodeBlockProps } from "./rich.tsx";
import styles from "./rich.module.css";

const theme: PrismTheme = Object.freeze({
  plain: { color: "var(--desk-code-ink)", backgroundColor: "var(--desk-code-bg)" },
  styles: [
    { types: ["comment", "prolog", "doctype", "cdata"], style: { color: "var(--desk-code-comment)", fontStyle: "italic" as const } },
    { types: ["string", "char", "regex", "inserted"], style: { color: "var(--desk-code-string)" } },
    { types: ["number", "boolean", "constant", "symbol"], style: { color: "var(--desk-code-number)" } },
    { types: ["attr-name", "property", "tag", "selector"], style: { color: "var(--desk-code-attr)" } },
    { types: ["function", "deleted", "class-name"], style: { color: "var(--desk-code-function)" } },
    { types: ["variable", "parameter", "namespace"], style: { color: "var(--desk-code-variable)" } },
    { types: ["keyword", "operator", "builtin", "atrule"], style: { color: "var(--desk-code-keyword)" } },
  ],
});

interface NumberedLine {
  readonly number: number;
  readonly tokens: readonly PlacedToken[];
}

interface PlacedToken {
  readonly offset: number;
  readonly token: Token;
}

const place = (line: readonly Token[]): PlacedToken[] => {
  let offset = 0;
  return line.map((token) => {
    const placed = { offset, token };
    offset += token.content.length;
    return placed;
  });
};

const numbered = (lines: readonly (readonly Token[])[]): NumberedLine[] =>
  lines.map((line, at) => ({ number: at + 1, tokens: place(line) }));

const CodeBody = ({ code, language }: CodeBlockProps) => (
  <Highlight code={code} language={language} theme={theme}>
    {({ className, style, tokens, getLineProps, getTokenProps }) => (
      <pre className={`${className} ${styles.code}`} style={style} data-language={language}>
        {numbered(tokens).map((line) => (
          <div key={line.number} {...getLineProps({ line: line.tokens.map((placed) => placed.token) })}>
            <span className={styles.lineNumber} aria-hidden="true">
              {line.number}
            </span>
            {line.tokens.map((placed) => (
              <span key={placed.offset} {...getTokenProps({ token: placed.token })} />
            ))}
          </div>
        ))}
      </pre>
    )}
  </Highlight>
);

export default CodeBody;
