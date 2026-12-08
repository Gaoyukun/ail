import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";

const writePackage = (out = join(import.meta.dirname, "..", "dist", "static", "ui-sdk")) => {
  const index = join(out, "sdk", "index.d.ts");
  const declared = /^export declare const HOST_API_VERSION = "(\d+\.\d+\.\d+)";$/m.exec(readFileSync(index, "utf8"));
  if (declared === null) {
    throw new Error(`${index} declares no HOST_API_VERSION string literal; the type package takes its version from it`);
  }
  const manifest = {
    name: "@ail/ui-sdk",
    version: declared[1],
    type: "module",
    types: "./sdk/index.d.ts",
    exports: { ".": { types: "./sdk/index.d.ts" } },
  };
  writeFileSync(join(out, "package.json"), `${JSON.stringify(manifest, null, 2)}\n`);
};

writePackage(process.argv[2]);
