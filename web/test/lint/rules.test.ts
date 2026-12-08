import { join, relative } from "node:path";
import { ESLint } from "eslint";
import { beforeAll, describe, expect, it } from "vitest";
import { z } from "zod";
import { createConfig } from "../../eslint-rules/config.ts";
import { walkFiles } from "../../scripts/walk.ts";

const INLINE_CONFIG = "(noInlineConfig)";

const expected: Readonly<Record<string, readonly string[]>> = Object.freeze({
  "src/views/a/react-effect.fail.tsx": ["ail/no-react-effect"],
  "src/views/a/effect-import.fail.tsx": ["ail/no-react-effect", "no-restricted-imports"],
  "src/domain/comments.fail.ts": ["ail/no-comments"],
  "src/domain/vite-ignore.fail.ts": ["ail/no-comments"],
  "src/domain/inline-config.fail.ts": ["ail/no-comments", "@typescript-eslint/no-explicit-any", INLINE_CONFIG],
  "src/domain/direct-io.fail.ts": ["ail/no-direct-io"],
  "src/domain/mutable.fail.ts": ["ail/no-module-mutable-state"],
  "src/views/a/nested.fail.tsx": ["react/no-unstable-nested-components"],
  "src/views/a/index-key.fail.tsx": ["react/no-array-index-key"],
  "src/views/a/jsx-key.fail.tsx": ["react/jsx-key"],
  "src/views/a/danger.fail.tsx": ["react/no-danger"],
  "src/views/a/hooks.fail.tsx": ["react-hooks/rules-of-hooks"],
  "src/domain/any.fail.ts": ["@typescript-eslint/no-explicit-any"],
  "src/domain/unsafe.fail.ts": [
    "@typescript-eslint/no-unsafe-argument",
    "@typescript-eslint/no-unsafe-assignment",
    "@typescript-eslint/no-unsafe-call",
    "@typescript-eslint/no-unsafe-member-access",
    "@typescript-eslint/no-unsafe-return",
  ],
  "src/domain/promises.fail.ts": ["@typescript-eslint/no-floating-promises"],
  "src/domain/misused-promises.fail.ts": ["@typescript-eslint/no-misused-promises"],
  "src/domain/unbound-method.fail.ts": ["@typescript-eslint/unbound-method"],
  "src/domain/non-null.fail.ts": ["@typescript-eslint/no-non-null-assertion"],
  "src/domain/layer.fail.ts": ["no-restricted-imports"],
  "src/platform/layer.fail.ts": ["no-restricted-imports"],
  "src/runtime/zustand.fail.ts": ["no-restricted-imports"],
  "src/ui/layer.fail.ts": ["no-restricted-imports"],
  "src/views/a/cross-area.fail.ts": ["no-restricted-imports"],
});

const gateRules: readonly string[] = Object.freeze([
  "ail/no-react-effect",
  "ail/no-comments",
  "ail/no-direct-io",
  "ail/no-module-mutable-state",
  "react/no-unstable-nested-components",
  "react/no-array-index-key",
  "react/jsx-key",
  "react/no-danger",
  "react-hooks/rules-of-hooks",
  "@typescript-eslint/no-explicit-any",
  "@typescript-eslint/no-unsafe-argument",
  "@typescript-eslint/no-unsafe-assignment",
  "@typescript-eslint/no-unsafe-call",
  "@typescript-eslint/no-unsafe-member-access",
  "@typescript-eslint/no-unsafe-return",
  "@typescript-eslint/no-floating-promises",
  "@typescript-eslint/no-misused-promises",
  "@typescript-eslint/unbound-method",
  "@typescript-eslint/no-non-null-assertion",
  "no-restricted-imports",
  INLINE_CONFIG,
]);

const ruleIds = (result: ESLint.LintResult): string[] => [
  ...new Set(
    result.messages.map(
      (message) =>
        message.ruleId ?? (message.message.includes("noInlineConfig") ? INLINE_CONFIG : `(fatal) ${message.message}`),
    ),
  ),
];

const describeMessages = (result: ESLint.LintResult): string[] =>
  result.messages.map((message) => `${message.line}:${message.column} ${message.ruleId ?? "(none)"} ${message.message}`);

const ResolvedConfig = z.looseObject({ rules: z.record(z.string(), z.unknown()) });

const severityOf = (entry: unknown): unknown => (Array.isArray(entry) ? (entry as unknown[])[0] : entry);

describe("f_1_lint_gates", () => {
  const web = join(import.meta.dirname, "../..");
  const cases = join(web, "test/lint/cases");
  const slash = (file: string): string => relative(cases, file).replaceAll("\\", "/");
  const files = walkFiles([cases], (file) => /\.tsx?$/.test(file)).map(slash);
  let results = new Map<string, ESLint.LintResult>();

  beforeAll(async () => {
    const eslint = new ESLint({ cwd: web, overrideConfigFile: true, overrideConfig: createConfig("test/lint/cases/") });
    const linted = await eslint.lintFiles([cases]);
    results = new Map(linted.map((result) => [slash(result.filePath), result]));
  }, 180_000);

  it("f_1_every_case_file_is_linted", () => {
    expect([...results.keys()].sort()).toEqual(files);
    expect(Object.keys(expected).filter((file) => !files.includes(file))).toEqual([]);
  });

  it("f_1_fail_cases_cover_every_gate_rule", () => {
    const covered = new Set(Object.values(expected).flat());
    expect(gateRules.filter((rule) => !covered.has(rule))).toEqual([]);
  });

  for (const file of files) {
    const rules = expected[file];
    if (rules === undefined) {
      it(`f_1_pass_${file}`, () => {
        const result = results.get(file);
        expect(result === undefined ? ["(not linted)"] : describeMessages(result)).toEqual([]);
      });
    } else {
      it(`f_1_fail_${file}`, () => {
        const result = results.get(file);
        const found = result === undefined ? [] : ruleIds(result);
        expect(rules.filter((rule) => !found.includes(rule))).toEqual([]);
      });
    }
  }

  it("f_1_use_effect_whitelist_is_empty", async () => {
    const eslint = new ESLint({ cwd: web, overrideConfigFile: true, overrideConfig: createConfig("") });
    const sources = walkFiles([join(web, "src")], (file) => /\.tsx?$/.test(file));
    expect(sources.length).toBeGreaterThan(0);
    for (const source of sources) {
      const resolved: unknown = await eslint.calculateConfigForFile(source);
      const config = ResolvedConfig.parse(resolved);
      expect([relative(web, source), severityOf(config.rules["ail/no-react-effect"])]).toEqual([relative(web, source), 2]);
      expect([relative(web, source), severityOf(config.rules["no-restricted-imports"])]).toEqual([relative(web, source), 2]);
    }
  }, 60_000);
});
