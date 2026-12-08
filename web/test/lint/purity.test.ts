import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { describe, expect, it } from "vitest";
import { checkPurity, runPurityCheck, scanText } from "../../scripts/purity.ts";

const address = (...octets: number[]): string => octets.join(".");

const posixHome = (root: string, name: string): string => ["", root, name, "repo"].join("/");

const drive = (letter: string, separator: string, ...parts: string[]): string => [`${letter}:`, ...parts].join(separator);

const withFiles = (files: Readonly<Record<string, string | Uint8Array>>, run: (dir: string) => void): void => {
  const dir = mkdtempSync(join(tmpdir(), "ail-purity-check-"));
  try {
    for (const [name, content] of Object.entries(files)) {
      writeFileSync(join(dir, name), content);
    }
    run(dir);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
};

describe("f_1_purity", () => {
  it("f_1_purity_reports_real_addresses_and_personal_paths", () => {
    const negatives = [
      `listen ${address(10, 20, 30, 40)}:8040`,
      `gateway ${address(192, 168, 1, 20)}`,
      `office ${address(172, 16, 4, 2)}`,
      `tailnet ${address(100, 101, 102, 103)}`,
      `public ${address(8, 8, 4, 4)}`,
      `home ${posixHome("home", "alice")}`,
      `mac ${posixHome("Users", "bob")}`,
      `windows ${drive("D", "\\", "work", "repo")}`,
      `forward ${drive("E", "/", "data")}`,
      `profile ${drive("C", "\\", "Users", "carol", "src")}`,
    ];
    for (const line of negatives) {
      expect([line, scanText(line).length]).toEqual([line, 1]);
    }
  });

  it("f_1_purity_passes_loopback_examples_placeholders_and_links", () => {
    const positives = [
      "http://127.0.0.1:8040/api/goals",
      "bind 0.0.0.0",
      "example 192.0.2.10 and 198.51.100.7 and 203.0.113.200",
      "/home/user/projects/app",
      "/Users/user/projects/app",
      "C:\\Users\\user\\projects\\app",
      "C:/Users/user/projects/app",
      "https://example.com/docs/a.b.c",
      "ws://127.0.0.1:4173/api/live",
      "version 22.12.0 and 1.2.3-rc.1",
      "session:s-1 blocks:4,5",
    ];
    for (const line of positives) {
      expect([line, scanText(line)]).toEqual([line, []]);
    }
  });

  it("f_1_purity_script_scans_text_and_skips_lockfiles_and_binaries", () => {
    const leak = `host ${address(10, 1, 2, 3)}\n`;
    withFiles({ "notes.md": "loopback 127.0.0.1\n", "package-lock.json": leak, "logo.png": new Uint8Array([0, 1, 2, ...Buffer.from(leak)]) }, (dir) => {
      expect(checkPurity([dir])).toEqual([]);
      expect(runPurityCheck([dir])).toBe(0);
    });
    withFiles({ "notes.md": `ok\n${leak}` }, (dir) => {
      expect(checkPurity([dir])).toEqual([`${join(dir, "notes.md")}:2 IPv4 address outside loopback, 0.0.0.0 and RFC 5737: ${address(10, 1, 2, 3)}`]);
      expect(runPurityCheck([dir])).toBe(1);
    });
    expect(runPurityCheck([])).toBe(2);
  });

  it("f_1_purity_web_and_contracts_are_clean", () => {
    const web = join(import.meta.dirname, "../..");
    expect(checkPurity([web, join(web, "../spec/contracts")])).toEqual([]);
  });
});
