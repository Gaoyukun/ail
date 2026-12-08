import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { describe, expect, it } from "vitest";
import { checkCssComments, findCssComments, runCssCommentCheck } from "../../scripts/css-comments.ts";

const withFiles = (files: Readonly<Record<string, string>>, run: (dir: string) => void): void => {
  const dir = mkdtempSync(join(tmpdir(), "ail-css-check-"));
  try {
    for (const [name, content] of Object.entries(files)) {
      writeFileSync(join(dir, name), content);
    }
    run(dir);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
};

describe("f_1_css_comments", () => {
  it("f_1_css_comments_are_reported_with_position", () => {
    const source = ".a { color: red; } /* note */\n.b {\n  margin: 0; /* multi\n  line */\n}\n/* unterminated";
    expect(findCssComments(source)).toEqual([
      { line: 1, column: 20, text: "/* note */" },
      { line: 3, column: 14, text: "/* multi line */" },
      { line: 6, column: 1, text: "/* unterminated" },
    ]);
  });

  it("f_1_css_comment_markers_inside_strings_pass", () => {
    const source = [
      '.a::before { content: "/* not a comment */"; }',
      ".b::after { content: '\\'/*'; }",
      '.c { background-image: url("icons/*.svg"); }',
      ".d { grid-template-areas: 'x */ y'; }",
    ].join("\n");
    expect(findCssComments(source)).toEqual([]);
  });

  it("f_1_css_comment_script_fails_on_comments_and_passes_clean_files", () => {
    withFiles({ "clean.css": ".a { color: red; }\n", "notes.txt": "/* not css */" }, (dir) => {
      expect(checkCssComments([dir])).toEqual([]);
      expect(runCssCommentCheck([dir])).toBe(0);
    });
    withFiles({ "dirty.css": ".a { color: red; }\n/* stray */\n" }, (dir) => {
      expect(checkCssComments([dir])).toEqual([`${join(dir, "dirty.css")}:2:1 CSS comment: /* stray */`]);
      expect(runCssCommentCheck([dir])).toBe(1);
    });
    expect(runCssCommentCheck([])).toBe(2);
  });
});
