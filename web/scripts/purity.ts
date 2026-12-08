import { readFileSync } from "node:fs";
import { basename } from "node:path";
import { walkFiles } from "./walk.ts";

export interface PurityHit {
  readonly line: number;
  readonly found: string;
  readonly reason: string;
}

const exampleNets: readonly string[] = Object.freeze(["192.0.2.", "198.51.100.", "203.0.113."]);

const allowedAddress = (octets: readonly number[]): boolean => {
  const text = octets.join(".");
  return octets[0] === 127 || text === "0.0.0.0" || exampleNets.some((net) => text.startsWith(net));
};

const placeholderDrive = /^[Cc]:[\\/]+Users[\\/]+user(?![\w.-])/;

const scanLine = (text: string): { readonly found: string; readonly reason: string }[] => {
  const hits: { readonly found: string; readonly reason: string }[] = [];
  for (const match of text.matchAll(/(?<![\w.])(\d{1,3})\.(\d{1,3})\.(\d{1,3})\.(\d{1,3})(?!\w|\.\d)/g)) {
    const octets = match.slice(1, 5).map(Number);
    if (octets.every((octet) => octet <= 255) && !allowedAddress(octets)) {
      hits.push({ found: match[0], reason: "IPv4 address outside loopback, 0.0.0.0 and RFC 5737" });
    }
  }
  for (const match of text.matchAll(/(?<![\w.~-])\/(home|Users)\/([^/\\\s"'`)<>]+)/g)) {
    if (match[2] !== "user") {
      hits.push({ found: match[0], reason: `personal ${match[1] ?? ""} directory` });
    }
  }
  for (const match of text.matchAll(/(?<![A-Za-z])[A-Za-z]:[\\/]/g)) {
    const rest = text.slice(match.index);
    if (!placeholderDrive.test(rest)) {
      hits.push({ found: rest.slice(0, 40), reason: "drive path outside C:\\Users\\user" });
    }
  }
  return hits;
};

export const scanText = (text: string): PurityHit[] =>
  text.split(/\r?\n/).flatMap((content, index) => scanLine(content).map((hit) => ({ line: index + 1, ...hit })));

const isText = (bytes: Buffer): boolean => !bytes.subarray(0, 8192).includes(0);

export const checkPurity = (paths: readonly string[]): string[] =>
  walkFiles(paths, (file) => basename(file) !== "package-lock.json").flatMap((file) => {
    const bytes = readFileSync(file);
    if (!isText(bytes)) {
      return [];
    }
    return scanText(bytes.toString("utf8")).map((hit) => `${file}:${hit.line} ${hit.reason}: ${hit.found}`);
  });

export const runPurityCheck = (paths: readonly string[]): number => {
  if (paths.length === 0) {
    console.error("usage: node scripts/check-purity.mjs <dir or file>...");
    return 2;
  }
  const hits = checkPurity(paths);
  for (const hit of hits) {
    console.error(hit);
  }
  if (hits.length > 0) {
    console.error(`${hits.length} purity hit(s): no personal machine addresses or paths in web/ and spec/contracts/`);
    return 1;
  }
  console.log(`purity check passed: ${paths.join(" ")}`);
  return 0;
};
