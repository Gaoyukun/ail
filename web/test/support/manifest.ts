export type RawManifest = Readonly<Record<string, unknown>>;

export type ThemeLayout = "skin" | "world" | "custom";

export interface ThemeSpec {
  readonly id: string;
  readonly layout: ThemeLayout;
  readonly stylesheet?: string;
}

export interface SlotSpec {
  readonly id: string;
  readonly slot: "left.section" | "right.panel";
}

export interface ManifestSpec {
  readonly hostApiVersion?: string;
  readonly styles?: readonly string[];
  readonly views?: readonly string[];
  readonly themes?: readonly ThemeSpec[];
  readonly slots?: readonly SlotSpec[];
  readonly extra?: RawManifest;
}

const FILE = Object.freeze({ sha256: "0000000000000000000000000000000000000000000000000000000000000000", bytes: 1 });

const text = (id: string) => ({ zh: id, en: id });

export const manifestOf = (id: string, spec: ManifestSpec = {}): RawManifest => {
  const styles = spec.styles ?? [];
  const themes = (spec.themes ?? []).map((theme) => ({
    id: theme.id,
    label: text(theme.id),
    layout: theme.layout,
    stylesheet: theme.stylesheet ?? "theme.css",
  }));
  const slots = (spec.slots ?? []).map((slot) => ({ id: slot.id, slot: slot.slot, title: text(slot.id) }));
  const packed = new Set(["entry.js", ...styles, ...themes.map((theme) => theme.stylesheet)]);
  return {
    schemaVersion: 1,
    id,
    name: "Demo",
    version: "1.0.0",
    hostApiVersion: spec.hostApiVersion ?? "^1.0.0",
    entry: "entry.js",
    ...(styles.length > 0 ? { styles } : {}),
    contributes: {
      views: (spec.views ?? ["main"]).map((view) => ({ id: view, title: text(view) })),
      ...(themes.length > 0 ? { themes } : {}),
      ...(slots.length > 0 ? { shellSlots: slots } : {}),
    },
    files: Object.fromEntries([...packed].map((path) => [path, FILE])),
    ...spec.extra,
  };
};
