import { join } from "node:path";
import js from "@eslint/js";
import { defineConfig } from "eslint/config";
import react from "eslint-plugin-react";
import reactHooks from "eslint-plugin-react-hooks";
import globals from "globals";
import tseslint from "typescript-eslint";
import { ail } from "./index.ts";

const effects = Object.freeze({
  name: "react",
  importNames: ["useEffect", "useLayoutEffect", "useInsertionEffect"],
  message: "Zero-effect gate: use pure computation, event handlers, key resets, useSyncExternalStore or ref cleanup callbacks.",
});

const zustandCreate = Object.freeze({
  name: "zustand",
  importNames: ["create"],
  message: "Use createStore from zustand/vanilla inside a Runtime factory.",
});

interface Layer {
  readonly dir: string;
  readonly allow: string;
  readonly message: string;
}

const layers: readonly Layer[] = Object.freeze([
  {
    dir: "src/domain",
    allow: String.raw`\./|zod$|@tanstack/query-core$|zustand/vanilla$`,
    message: "domain depends only on zod, @tanstack/query-core and zustand/vanilla.",
  },
  {
    dir: "src/platform",
    allow: String.raw`\./|\.\./domain/ports\.ts$`,
    message: "platform depends only on the port types in domain/ports.ts.",
  },
  {
    dir: "src/runtime",
    allow: String.raw`\./|\.\./(domain|sdk)/|react$|@tanstack/(react-query|query-core)$|zustand/vanilla$|@ail/ui-sdk$|flexlayout-react$`,
    message: "runtime depends only on domain and sdk.",
  },
  {
    dir: "src/sdk",
    allow: String.raw`\./|\.\./(domain|runtime)/|react$`,
    message: "sdk depends only on react, domain types and the runtime bindings.",
  },
  {
    dir: "src/ui",
    allow: String.raw`\./|\.\./(sdk|runtime|i18n)/|@ail/ui-sdk$|react$|react-dom$|@radix-ui/|@tanstack/react-virtual$|react-markdown$|remark-gfm$|prism-react-renderer$|diff$`,
    message: "ui depends only on sdk, runtime and i18n.",
  },
  {
    dir: "src/i18n",
    allow: String.raw`\./|\.\./runtime/|react$`,
    message: "i18n depends only on the runtime bindings.",
  },
  {
    dir: "src/shell",
    allow: String.raw`\./|\.\./(ui|sdk|runtime|i18n)/|@ail/ui-sdk$|react$|flexlayout-react(/style/[a-z_]+\.css)?$`,
    message: "shell depends only on ui, sdk, runtime and i18n.",
  },
  {
    dir: "src/plugins",
    allow: String.raw`\./|\.\./(ui|sdk|runtime|i18n)/|@ail/ui-sdk$|react$|zod$`,
    message: "plugins depends only on ui, sdk, runtime, i18n and zod.",
  },
  {
    dir: "src/views/*",
    allow: String.raw`\./|\.\./\.\./(ui|sdk|runtime|i18n)/|@ail/ui-sdk$|react$|@xyflow/react(/dist/style\.css)?$|@dagrejs/dagre$|@xterm/xterm(/css/xterm\.css)?$|@xterm/addon-(fit|search|web-links)$`,
    message: "a view area depends only on ui, sdk, runtime and i18n, never on another area.",
  },
]);

const restricted = (patterns: readonly { readonly regex: string; readonly message: string }[]): ["error", unknown] => [
  "error",
  { paths: [effects, zustandCreate], patterns },
];

export const createConfig = (root: string) =>
  defineConfig([
    { ignores: root === "" ? ["dist/**", "node_modules/**", "test/lint/cases/**"] : ["dist/**", "node_modules/**"] },
    {
      files: [`${root}*.{ts,mjs}`, `${root}{src,report-kit,eslint-rules,scripts,test,e2e}/**/*.{ts,tsx,mjs}`],
      extends: [js.configs.recommended, tseslint.configs.recommendedTypeChecked],
      linterOptions: { noInlineConfig: true, reportUnusedDisableDirectives: "error" },
      languageOptions: {
        ecmaVersion: 2023,
        sourceType: "module",
        globals: globals.node,
        parserOptions: { projectService: true, tsconfigRootDir: join(import.meta.dirname, "..") },
      },
      plugins: { ail, react, "react-hooks": { rules: reactHooks.rules } },
      settings: { react: { version: "19.3" } },
      rules: {
        "ail/no-react-effect": "error",
        "ail/no-comments": "error",
        "ail/no-direct-io": "error",
        "ail/no-module-mutable-state": "error",
        "react/no-unstable-nested-components": ["error", { allowAsProps: false }],
        "react/no-array-index-key": "error",
        "react/jsx-key": "error",
        "react/no-danger": "error",
        "react-hooks/rules-of-hooks": "error",
        "@typescript-eslint/no-explicit-any": "error",
        "@typescript-eslint/no-unsafe-argument": "error",
        "@typescript-eslint/no-unsafe-assignment": "error",
        "@typescript-eslint/no-unsafe-call": "error",
        "@typescript-eslint/no-unsafe-member-access": "error",
        "@typescript-eslint/no-unsafe-return": "error",
        "@typescript-eslint/no-floating-promises": "error",
        "@typescript-eslint/no-misused-promises": [
          "error",
          {
            checksConditionals: true,
            checksSpreads: true,
            checksVoidReturn: {
              arguments: true,
              attributes: true,
              inheritedMethods: true,
              properties: true,
              returns: true,
              variables: true,
            },
          },
        ],
        "@typescript-eslint/unbound-method": "error",
        "@typescript-eslint/no-non-null-assertion": "error",
        "no-restricted-imports": restricted([]),
      },
    },
    {
      files: [`${root}{src,report-kit}/**/*.{ts,tsx}`],
      languageOptions: { globals: globals.browser },
    },
    {
      files: [`${root}src/platform/**`, `${root}report-kit/**`],
      rules: { "ail/no-direct-io": "off" },
    },
    ...layers.map((layer) => ({
      files: [`${root}${layer.dir}/**`],
      rules: { "no-restricted-imports": restricted([{ regex: `^(?!${layer.allow})`, message: layer.message }]) },
    })),
  ]);
