import { readFileSync } from "node:fs";
import { walkFiles } from "./walk.ts";

export interface CssComment {
  readonly line: number;
  readonly column: number;
  readonly text: string;
}

export const findCssComments = (source: string): CssComment[] => {
  const found: CssComment[] = [];
  let line = 1;
  let column = 1;
  let quote: string | null = null;
  let index = 0;
  const advance = (): void => {
    if (source[index] === "\n") {
      line += 1;
      column = 1;
    } else {
      column += 1;
    }
    index += 1;
  };
  while (index < source.length) {
    const char = source[index];
    if (quote !== null) {
      if (char === "\\") {
        advance();
      } else if (char === quote) {
        quote = null;
      }
      advance();
      continue;
    }
    if (char === '"' || char === "'") {
      quote = char;
      advance();
      continue;
    }
    if (char === "/" && source[index + 1] === "*") {
      const start = { line, column, index };
      const end = source.indexOf("*/", index + 2);
      const stop = end === -1 ? source.length : end + 2;
      while (index < stop) {
        advance();
      }
      found.push({ line: start.line, column: start.column, text: source.slice(start.index, stop).replace(/\s+/g, " ") });
      continue;
    }
    advance();
  }
  return found;
};

export const checkCssComments = (paths: readonly string[]): string[] =>
  walkFiles(paths, (file) => file.endsWith(".css")).flatMap((file) =>
    findCssComments(readFileSync(file, "utf8")).map(
      (comment) => `${file}:${comment.line}:${comment.column} CSS comment: ${comment.text}`,
    ),
  );

export const runCssCommentCheck = (paths: readonly string[]): number => {
  if (paths.length === 0) {
    console.error("usage: node scripts/check-css-comments.mjs <dir or file>...");
    return 2;
  }
  const violations = checkCssComments(paths);
  for (const violation of violations) {
    console.error(violation);
  }
  if (violations.length > 0) {
    console.error(`${violations.length} CSS comment(s) found`);
    return 1;
  }
  console.log(`CSS zero-comment check passed: ${paths.join(" ")}`);
  return 0;
};
