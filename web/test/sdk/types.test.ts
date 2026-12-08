import { execFileSync } from "node:child_process";
import { cpSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync } from "node:fs";
import { join, relative, sep } from "node:path";
import ts from "typescript";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { HOST_API_VERSION } from "../../src/sdk/index.ts";

const web = (...parts: readonly string[]): string => join(import.meta.dirname, "../..", ...parts);

const ENTITY_TYPES = Object.freeze([
  "Client",
  "Goal",
  "GoalDetail",
  "Workflow",
  "WorkflowEdge",
  "Session",
  "QueueEvent",
  "ReportSummary",
  "Job",
  "InteractionKind",
]);

const SENTINEL = "__AIL_UI_SDK_RUNTIME__";

const specSurface = (): string[] => {
  const spec = readFileSync(web("../.ail/spec/frontend.md"), "utf8");
  const block = /```ts\n(export const HOST_API_VERSION[\s\S]*?)```/.exec(spec)?.[1];
  if (block === undefined) {
    throw new Error("frontend.md has no ts code block starting with export const HOST_API_VERSION");
  }
  return [...block.matchAll(/export (?:const|type|interface|function) (\w+)/g)].map((match) => match[1] ?? "");
};

const diagnosticsText = (diagnostics: readonly ts.Diagnostic[]): string[] =>
  diagnostics.map((diagnostic) => {
    const text = ts.flattenDiagnosticMessageText(diagnostic.messageText, "\n");
    const file = diagnostic.file;
    if (file === undefined || diagnostic.start === undefined) {
      return text;
    }
    const { line, character } = file.getLineAndCharacterOfPosition(diagnostic.start);
    return `${file.fileName}:${line + 1}:${character + 1} ${text}`;
  });

const emitPackage = (outDir: string): void => {
  const parsed = ts.getParsedCommandLineOfConfigFile(
    web("tsconfig.sdk.json"),
    { outDir },
    {
      ...ts.sys,
      onUnRecoverableConfigFileDiagnostic: (diagnostic) => {
        throw new Error(diagnosticsText([diagnostic]).join("\n"));
      },
    },
  );
  if (parsed === undefined) {
    throw new Error("tsconfig.sdk.json cannot be read");
  }
  const program = ts.createProgram({ rootNames: parsed.fileNames, options: parsed.options });
  const emitted = program.emit();
  expect(diagnosticsText([...parsed.errors, ...ts.getPreEmitDiagnostics(program), ...emitted.diagnostics])).toEqual([]);
  execFileSync(process.execPath, [web("scripts/sdk-package.mjs"), outDir]);
};

const filesUnder = (root: string): string[] =>
  readdirSync(root, { recursive: true, withFileTypes: true })
    .filter((entry) => entry.isFile())
    .map((entry) => relative(root, join(entry.parentPath, entry.name)).split(sep).join("/"))
    .sort();

const specifiersOf = (text: string): string[] =>
  [...text.matchAll(/(?:from |import\()"([^"]+)"/g)].map((match) => match[1] ?? "");

describe("x_4_sdk_type_package", () => {
  let scratch = "";
  let pkg = "";

  beforeAll(() => {
    const cache = web("node_modules", ".cache");
    mkdirSync(cache, { recursive: true });
    scratch = mkdtempSync(join(cache, "ail-ui-sdk-"));
    pkg = join(scratch, "node_modules", "@ail", "ui-sdk");
    emitPackage(join(scratch, "emitted"));
    cpSync(join(scratch, "emitted"), pkg, { recursive: true });
  });

  afterAll(() => {
    rmSync(scratch, { recursive: true, force: true });
  });

  it("x_4_type_package_is_named_and_versioned_after_the_sdk", () => {
    const manifest: unknown = JSON.parse(readFileSync(join(pkg, "package.json"), "utf8"));
    expect(manifest).toEqual({
      name: "@ail/ui-sdk",
      version: HOST_API_VERSION,
      type: "module",
      types: "./sdk/index.d.ts",
      exports: { ".": { types: "./sdk/index.d.ts" } },
    });
  });

  it("x_4_type_package_references_only_sdk_model_and_react", () => {
    const files = filesUnder(pkg);
    expect(files.filter((file) => file !== "package.json" && file !== "domain/model.d.ts" && !file.startsWith("sdk/"))).toEqual(
      [],
    );
    for (const file of files.filter((name) => name.endsWith(".d.ts"))) {
      const text = readFileSync(join(pkg, file), "utf8");
      expect(text).not.toMatch(/zod|runtime\//);
      expect(specifiersOf(text).filter((specifier) => !specifier.startsWith(".") && specifier !== "react")).toEqual([]);
    }
  });

  it("x_4_type_package_exports_exactly_the_sdk_v1_surface", () => {
    const index = join(pkg, "sdk", "index.d.ts");
    const program = ts.createProgram({ rootNames: [index], options: { types: [], noEmit: true } });
    const source = program.getSourceFile(index);
    const module = source === undefined ? undefined : program.getTypeChecker().getSymbolAtLocation(source);
    if (module === undefined) {
      throw new Error(`${index} is not a module`);
    }
    const exported = program.getTypeChecker().getExportsOfModule(module).map((symbol) => symbol.name);
    expect(exported.sort()).toEqual([...specSurface(), ...ENTITY_TYPES, SENTINEL].sort());
  });

  it("x_4_fixture_plugin_typechecks_against_the_package_alone", () => {
    const fixture = web("test/sdk/fixtures/consumer.tsx");
    const program = ts.createProgram({
      rootNames: [fixture],
      options: {
        target: ts.ScriptTarget.ES2022,
        module: ts.ModuleKind.ESNext,
        moduleResolution: ts.ModuleResolutionKind.Bundler,
        jsx: ts.JsxEmit.ReactJSX,
        strict: true,
        noEmit: true,
        skipLibCheck: false,
        types: [],
        paths: { "@ail/ui-sdk": [pkg] },
      },
    });
    expect(diagnosticsText(ts.getPreEmitDiagnostics(program))).toEqual([]);
    const sources = program.getSourceFiles().map((file) => file.fileName.split(sep).join("/"));
    expect(sources.filter((file) => file.includes("/web/src/"))).toEqual([]);
    expect(sources).toContain(join(pkg, "sdk", "index.d.ts").split(sep).join("/"));
  });

  it("x_4_sentinel_lives_only_in_the_sdk_runtime_module", () => {
    const src = web("src");
    const holders = filesUnder(src).filter((file) => readFileSync(join(src, file), "utf8").includes(SENTINEL));
    expect(holders).toEqual(["sdk/index.ts"]);
  });
});
