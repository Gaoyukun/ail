import { createHash } from "node:crypto";

const PLUGIN_YAML = "version: 1\nui: {path: ui/dist}\n";

export const text = (zh: string, en: string) => ({ zh, en });

export const pluginBundle = (
  manifest: Readonly<Record<string, unknown>>,
  files: Readonly<Record<string, string>>,
): Record<string, string> => {
  const listed = Object.fromEntries(
    Object.entries(files).map(([path, content]) => [
      path,
      { sha256: createHash("sha256").update(content, "utf8").digest("hex"), bytes: Buffer.byteLength(content, "utf8") },
    ]),
  );
  return {
    ".ail/plugin.yaml": PLUGIN_YAML,
    "ui/dist/manifest.json": `${JSON.stringify({ ...manifest, files: listed }, null, 2)}\n`,
    ...Object.fromEntries(Object.entries(files).map(([path, content]) => [`ui/dist/${path}`, content])),
  };
};
