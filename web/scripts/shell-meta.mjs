import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";

const SOURCES = Object.freeze(["spec/contracts/api/routes.yaml", "spec/contracts/api/live.yaml"]);

const apiContract = (repo = join(import.meta.dirname, "..", "..")) => {
  const hash = createHash("sha256");
  for (const source of SOURCES) {
    const text = Buffer.from(readFileSync(join(repo, source), "utf8").replaceAll("\r\n", "\n"), "utf8");
    const length = Buffer.alloc(8);
    length.writeBigUInt64BE(BigInt(text.length));
    hash.update(length);
    hash.update(text);
  }
  return hash.digest("hex").slice(0, 12);
};

const writeMeta = (dist = join(import.meta.dirname, "..", "dist")) => {
  const repo = join(import.meta.dirname, "..", "..");
  const types = join(dist, "static", "ui-sdk", "sdk", "index.d.ts");
  const declared = /^export declare const HOST_API_VERSION = "(\d+\.\d+\.\d+)";$/m.exec(readFileSync(types, "utf8"));
  if (declared === null) {
    throw new Error(`${types} declares no HOST_API_VERSION string literal; shell.json takes hostApiVersion from it`);
  }
  const commit = execFileSync("git", ["rev-parse", "--short=12", "HEAD"], { cwd: repo, encoding: "utf8" }).trim();
  if (commit.length === 0) {
    throw new Error("git rev-parse --short=12 HEAD printed nothing; shell.json needs the commit");
  }
  const meta = { schemaVersion: 1, hostApiVersion: declared[1], apiContract: apiContract(repo), commit };
  writeFileSync(join(dist, "shell.json"), `${JSON.stringify(meta, null, 2)}\n`);
};

writeMeta(process.argv[2]);
