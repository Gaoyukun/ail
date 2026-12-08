import type { DeskCommands } from "../../runtime/react.tsx";
import { BINDING_SCOPES, PERMISSIONS } from "../../runtime/reads.tsx";
import type { ReadOutput } from "../../runtime/reads.tsx";
import { pick } from "./prefs.ts";

type BodyOf<C extends keyof DeskCommands> = Parameters<DeskCommands[C]>[0]["body"];

export type BindingItem = ReadOutput<"HarnessBindings">["items"][number];

export type CapacityItem = ReadOutput<"ResourceCapacity">["items"][number];

export type EnvelopeItem = ReadOutput<"PluginEnvelopes">["items"][number];

export const BINDING_COLUMNS = Object.freeze(["scope", "key", "harness", "model", "thinking", "client_name"] as const);

export const CAPACITY_COLUMNS = Object.freeze(["resource", "client_name", "capacity"] as const);

export const ENVELOPE_COLUMNS = Object.freeze(["project", "permissions"] as const);

export type Cells<K extends string> = Readonly<Record<K, string>>;

export type BindingCells = Cells<(typeof BINDING_COLUMNS)[number]>;

export type CapacityCells = Cells<(typeof CAPACITY_COLUMNS)[number]>;

export type EnvelopeCells = Cells<(typeof ENVELOPE_COLUMNS)[number]>;

const optional = (text: string): string | null => (text.trim() === "" ? null : text.trim());

const required = (column: string, text: string): string => {
  const value = text.trim();
  if (value === "") {
    throw new TypeError(`${column} must not be empty`);
  }
  return value;
};

const count = (column: string, text: string): number => {
  const value = text.trim();
  if (!/^\d+$/.test(value)) {
    throw new TypeError(`${column} must be a whole number, not "${text}"`);
  }
  return Number(value);
};

export const bindingCells = (item: BindingItem): BindingCells => ({
  scope: item.scope,
  key: item.key,
  harness: item.harness,
  model: item.model ?? "",
  thinking: item.thinking ?? "",
  client_name: item.client_name ?? "",
});

export const EMPTY_BINDING: BindingCells = Object.freeze({
  scope: "tier",
  key: "",
  harness: "",
  model: "",
  thinking: "",
  client_name: "",
});

export const bindingsBody = (rows: readonly BindingCells[]): BodyOf<"saveHarnessBindings"> => ({
  items: rows.map((row) => ({
    scope: pick(BINDING_SCOPES, row.scope),
    key: required("key", row.key),
    harness: required("harness", row.harness),
    model: optional(row.model),
    thinking: optional(row.thinking),
    client_name: optional(row.client_name),
  })),
});

export const capacityCells = (item: CapacityItem): CapacityCells => ({
  resource: item.resource,
  client_name: item.client_name,
  capacity: String(item.capacity),
});

export const EMPTY_CAPACITY: CapacityCells = Object.freeze({ resource: "", client_name: "", capacity: "" });

export const capacityBody = (rows: readonly CapacityCells[]): BodyOf<"saveResourceCapacity"> => ({
  items: rows.map((row) => ({
    resource: required("resource", row.resource),
    client_name: required("client_name", row.client_name),
    capacity: count("capacity", row.capacity),
  })),
});

export const envelopeCells = (item: EnvelopeItem): EnvelopeCells => ({
  project: item.project,
  permissions: item.permissions.join(" "),
});

export const EMPTY_ENVELOPE: EnvelopeCells = Object.freeze({ project: "", permissions: "" });

export const envelopesBody = (rows: readonly EnvelopeCells[]): BodyOf<"savePluginEnvelopes"> => ({
  items: rows.map((row) => ({
    project: required("project", row.project),
    permissions: row.permissions
      .split(/[\s,]+/)
      .filter((name) => name !== "")
      .map((name) => pick(PERMISSIONS, name)),
  })),
});
