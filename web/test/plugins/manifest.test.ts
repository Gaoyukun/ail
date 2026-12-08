import { describe, expect, it } from "vitest";
import { hostApiAccepts, parseManifest } from "../../src/plugins/manifest.ts";
import { manifestOf } from "../support/manifest.ts";
import type { RawManifest } from "../support/manifest.ts";

const ID = "demo";

const FILE = Object.freeze({ sha256: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", bytes: 3 });

const base = (): Record<string, unknown> => ({ ...manifestOf(ID) });

const withContributes = (contributes: unknown): RawManifest => ({ ...base(), contributes });

const withFiles = (files: unknown): RawManifest => ({ ...base(), files });

describe("x_4_plugin_manifest", () => {
  it("x_4_manifest_defaults_styles_and_contribution_lists", () => {
    const manifest = parseManifest(ID, base());
    expect(manifest.styles).toEqual([]);
    expect(manifest.contributes.themes).toEqual([]);
    expect(manifest.contributes.shellSlots).toEqual([]);
  });

  it("x_4_manifest_accepts_every_contribution_kind", () => {
    const manifest = parseManifest(
      ID,
      manifestOf(ID, {
        styles: ["style.css"],
        themes: [
          { id: "amber", layout: "skin" },
          { id: "world", layout: "world", stylesheet: "world.css" },
        ],
        slots: [
          { id: "stats", slot: "right.panel" },
          { id: "nav", slot: "left.section" },
        ],
      }),
    );
    expect(manifest.contributes.themes.map((theme) => theme.layout)).toEqual(["skin", "world"]);
    expect(manifest.contributes.shellSlots.map((slot) => slot.slot)).toEqual(["right.panel", "left.section"]);
  });

  const rejected: readonly (readonly [string, RawManifest])[] = [
    ["unknown top-level field", { ...base(), kind: "view" }],
    ["schemaVersion 2", { ...base(), schemaVersion: 2 }],
    ["id shell", { ...manifestOf("shell") }],
    ["id with a slash", { ...base(), id: "a/b" }],
    ["id starting with a dot", { ...base(), id: ".demo" }],
    ["id longer than 64", { ...base(), id: "a".repeat(65) }],
    ["blank name", { ...base(), name: "  " }],
    ["version with build metadata", { ...base(), version: "1.0.0+abc" }],
    ["version with whitespace", { ...base(), version: "1.0 .0" }],
    ["empty version", { ...base(), version: "" }],
    ["tilde range", { ...base(), hostApiVersion: "~1.0.0" }],
    ["two-part version", { ...base(), hostApiVersion: "^1.0" }],
    ["prerelease", { ...base(), hostApiVersion: "^1.0.0-beta.1" }],
    ["part beyond u32", { ...base(), hostApiVersion: "^4294967296.0.0" }],
    ["entry with ..", { ...base(), entry: "../entry.js", files: { "../entry.js": FILE } }],
    ["absolute entry", { ...base(), entry: "/entry.js" }],
    ["entry with a backslash", { ...base(), entry: "dist\\entry.js" }],
    ["entry that is not js", { ...base(), entry: "entry.ts", files: { "entry.ts": FILE } }],
    ["duplicate styles", { ...manifestOf(ID, { styles: ["a.css"] }), styles: ["a.css", "a.css"] }],
    ["style that is not css", { ...base(), styles: ["a.js"], files: { "entry.js": FILE, "a.js": FILE } }],
    ["all contribution lists empty", withContributes({ views: [], themes: [], shellSlots: [] })],
    ["missing contributes", { ...base(), contributes: undefined }],
    ["unknown contribution list", withContributes({ views: [{ id: "main", title: { zh: "主", en: "Main" } }], panels: [] })],
    ["unknown view field", withContributes({ views: [{ id: "main", title: { zh: "主", en: "Main" }, icon: "x" }] })],
    ["title without en", withContributes({ views: [{ id: "main", title: { zh: "主" } }] })],
    [
      "duplicate view ids",
      withContributes({
        views: [
          { id: "main", title: { zh: "主", en: "Main" } },
          { id: "main", title: { zh: "副", en: "Second" } },
        ],
      }),
    ],
    [
      "unknown theme layout",
      {
        ...manifestOf(ID, { themes: [{ id: "t", layout: "skin" }] }),
        contributes: {
          themes: [{ id: "t", label: { zh: "t", en: "t" }, layout: "full", stylesheet: "theme.css" }],
        },
      },
    ],
    [
      "unknown slot",
      withContributes({ shellSlots: [{ id: "s", slot: "top.bar", title: { zh: "s", en: "s" } }] }),
    ],
    ["entry missing from files", withFiles({ "other.js": FILE })],
    ["theme stylesheet missing from files", { ...manifestOf(ID, { themes: [{ id: "t", layout: "skin" }] }), files: { "entry.js": FILE } }],
    ["manifest.json listed in files", withFiles({ "entry.js": FILE, "manifest.json": FILE })],
    ["file key with ..", withFiles({ "entry.js": FILE, "a/../b.js": FILE })],
    ["uppercase sha256", withFiles({ "entry.js": { sha256: "A".repeat(64), bytes: 1 } })],
    ["negative bytes", withFiles({ "entry.js": { sha256: "a".repeat(64), bytes: -1 } })],
    ["unknown file field", withFiles({ "entry.js": { ...FILE, mode: 420 } })],
  ];

  for (const [what, raw] of rejected) {
    it(`x_4_manifest_rejects_${what.replaceAll(" ", "_")}`, () => {
      expect(() => parseManifest(ID, raw)).toThrow(TypeError);
    });
  }

  it("x_4_manifest_rejects_an_id_other_than_the_listed_plugin", () => {
    expect(() => parseManifest("other", base())).toThrow(/is not the listed plugin "other"/);
  });
});

describe("x_4_host_api_compatibility", () => {
  const table: readonly (readonly [string, string, boolean])[] = [
    ["^1.0.0", "1.0.0", true],
    ["^1.0.0", "1.4.2", true],
    ["^1.0.0", "2.0.0", false],
    ["^1.1.0", "1.0.0", false],
    ["^1.0.1", "1.0.0", false],
    ["^2.0.0", "1.0.0", false],
    ["1.0.0", "1.0.0", true],
    ["1.0.0", "1.0.1", false],
    ["1.1.0", "1.0.0", false],
    ["^0.2.0", "0.2.5", true],
    ["^0.2.0", "0.3.0", false],
    ["^0.2.3", "0.2.1", false],
    ["^0.0.3", "0.0.3", true],
    ["^0.0.3", "0.0.4", false],
    ["^0.0.0", "0.0.0", true],
  ];

  for (const [range, host, accepted] of table) {
    it(`x_4_host_api_${range}_against_${host}_is_${String(accepted)}`, () => {
      expect(hostApiAccepts(range, host)).toBe(accepted);
    });
  }

  it("x_4_host_api_refuses_a_malformed_shell_version", () => {
    expect(() => hostApiAccepts("^1.0.0", "^1.0.0")).toThrow(TypeError);
  });
});
