import { z } from "zod";

const ID = /^[A-Za-z0-9][A-Za-z0-9_.-]*$/;

const HOST_API = /^(\^?)(\d+)\.(\d+)\.(\d+)$/;

const SHA256 = /^[0-9a-f]{64}$/;

const U32_MAX = 0xffff_ffff;

const plain = (path: string): boolean =>
  !path.startsWith("/") &&
  !path.includes("\\") &&
  path.split("/").every((part) => part !== "" && part !== "." && part !== "..");

const PLAIN = "must be a relative path without a leading /, \\, empty, . or .. segments";

const CssPath = z
  .string()
  .refine(plain, PLAIN)
  .refine((path) => path.endsWith(".css"), { message: "must be a .css file" });

const EntryPath = z
  .string()
  .refine(plain, PLAIN)
  .refine((path) => path.endsWith(".js") || path.endsWith(".mjs"), { message: "must be a .js or .mjs file" });

const Text = z.strictObject({ zh: z.string(), en: z.string() });

const View = z.strictObject({ id: z.string().min(1), title: Text });

const Theme = z.strictObject({
  id: z.string().min(1),
  label: Text,
  layout: z.enum(["skin", "world", "custom"]),
  stylesheet: CssPath,
});

const ShellSlot = z.strictObject({
  id: z.string().min(1),
  slot: z.enum(["left.section", "right.panel"]),
  title: Text,
});

const uniqueIds = (items: readonly { readonly id: string }[]): boolean =>
  new Set(items.map((item) => item.id)).size === items.length;

const Contributes = z
  .strictObject({
    views: z.array(View).refine(uniqueIds, { message: "view ids must be unique" }).default([]),
    themes: z.array(Theme).refine(uniqueIds, { message: "theme ids must be unique" }).default([]),
    shellSlots: z.array(ShellSlot).refine(uniqueIds, { message: "shellSlots ids must be unique" }).default([]),
  })
  .refine((value) => value.views.length + value.themes.length + value.shellSlots.length > 0, {
    message: "views, themes and shellSlots are all empty",
  });

const parseHostApi = (text: string): { readonly caret: boolean; readonly parts: readonly [number, number, number] } | null => {
  const match = HOST_API.exec(text);
  if (match === null) {
    return null;
  }
  const parts = [Number(match[2]), Number(match[3]), Number(match[4])] as const;
  return parts.every((part) => part <= U32_MAX) ? { caret: match[1] === "^", parts } : null;
};

export const ManifestV1 = z
  .strictObject({
    schemaVersion: z.literal(1),
    id: z
      .string()
      .max(64)
      .regex(ID)
      .refine((id) => id !== "shell", { message: "shell is the embedded web shell, not an uploaded plugin" }),
    name: z.string().refine((name) => name.trim() !== "", { message: "is empty" }),
    version: z.string().regex(/^[^+\s]+$/, { message: "is empty or holds + or whitespace" }),
    hostApiVersion: z.string().refine((range) => parseHostApi(range) !== null, {
      message: "is not ^MAJOR.MINOR.PATCH or MAJOR.MINOR.PATCH in decimal numbers",
    }),
    entry: EntryPath,
    styles: z
      .array(CssPath)
      .refine((styles) => new Set(styles).size === styles.length, { message: "styles must not repeat" })
      .default([]),
    contributes: Contributes,
    files: z.record(z.string(), z.strictObject({ sha256: z.string().regex(SHA256), bytes: z.number().int().nonnegative() })),
  })
  .superRefine((manifest, context) => {
    for (const path of Object.keys(manifest.files)) {
      if (path === "manifest.json" || !plain(path)) {
        context.addIssue({ code: "custom", message: `${path} cannot be a listed bundle file`, path: ["files", path] });
      }
    }
    const packed = [manifest.entry, ...manifest.styles, ...manifest.contributes.themes.map((theme) => theme.stylesheet)];
    for (const path of packed) {
      if (path === "manifest.json" || !Object.hasOwn(manifest.files, path)) {
        context.addIssue({ code: "custom", message: `the bundle has no ${path}`, path: ["files"] });
      }
    }
  });

export type Manifest = z.output<typeof ManifestV1>;

export const parseManifest = (pluginId: string, raw: unknown): Manifest => {
  const parsed = ManifestV1.safeParse(raw);
  if (!parsed.success) {
    throw new TypeError(z.prettifyError(parsed.error));
  }
  if (parsed.data.id !== pluginId) {
    throw new TypeError(`id ${JSON.stringify(parsed.data.id)} is not the listed plugin ${JSON.stringify(pluginId)}`);
  }
  return parsed.data;
};

const compare = (a: readonly number[], b: readonly number[]): number => {
  for (let index = 0; index < 3; index += 1) {
    const difference = (a[index] ?? 0) - (b[index] ?? 0);
    if (difference !== 0) {
      return difference;
    }
  }
  return 0;
};

export const hostApiAccepts = (range: string, hostVersion: string): boolean => {
  const wanted = parseHostApi(range);
  const host = parseHostApi(hostVersion);
  if (wanted === null || host === null || host.caret) {
    throw new TypeError(`cannot compare hostApiVersion ${JSON.stringify(range)} with the shell's ${JSON.stringify(hostVersion)}`);
  }
  const [major, minor, patch] = wanted.parts;
  const [hostMajor, hostMinor, hostPatch] = host.parts;
  if (!wanted.caret) {
    return compare(wanted.parts, host.parts) === 0;
  }
  if (compare(host.parts, wanted.parts) < 0) {
    return false;
  }
  if (major > 0) {
    return hostMajor === major;
  }
  if (minor > 0) {
    return hostMajor === 0 && hostMinor === minor;
  }
  return hostMajor === 0 && hostMinor === 0 && hostPatch === patch;
};
