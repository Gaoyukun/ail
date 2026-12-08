import { z } from "zod";
import type { ReportKind, ViewTarget } from "./model.ts";

export type { ReportKind, ViewTarget };

const Id = z.string().min(1);

const Version = z.number().int().positive();

export const ViewTargetSchema: z.ZodType<ViewTarget> = z.discriminatedUnion("view", [
  z.strictObject({ view: z.literal("goal"), goal_id: Id, workflow_id: Id.optional() }),
  z.strictObject({ view: z.literal("session"), session_id: Id }),
  z.strictObject({ view: z.literal("report"), report_id: Id, version: Version.optional() }),
  z.strictObject({ view: z.literal("job"), job_id: Id }),
  z.strictObject({ view: z.literal("terminal"), terminal_id: Id }),
  z.strictObject({ view: z.literal("config") }),
  z.strictObject({ view: z.literal("journal") }),
  z.strictObject({ view: z.literal("telemetry") }),
  z.strictObject({ view: z.literal("plugin"), plugin_id: Id, view_id: Id }),
]);

export type ViewKind = ViewTarget["view"];

const fields: Readonly<Record<ViewKind, readonly string[]>> = Object.freeze({
  goal: ["goal_id", "workflow_id"],
  session: ["session_id"],
  report: ["report_id", "version"],
  job: ["job_id"],
  terminal: ["terminal_id"],
  config: [],
  journal: [],
  telemetry: [],
  plugin: ["plugin_id", "view_id"],
});

const identity: Readonly<Record<ViewKind, readonly string[]>> = Object.freeze({
  goal: ["goal_id"],
  session: ["session_id"],
  report: ["report_id"],
  job: ["job_id"],
  terminal: ["terminal_id"],
  config: [],
  journal: [],
  telemetry: [],
  plugin: ["plugin_id", "view_id"],
});

const isViewKind = (value: string): value is ViewKind => Object.hasOwn(fields, value);

const valueOf = (target: ViewTarget, field: string): string | number | undefined =>
  (target as Readonly<Record<string, string | number | undefined>>)[field];

export const checkViewTarget = (value: unknown): ViewTarget => {
  const parsed = ViewTargetSchema.safeParse(value);
  if (!parsed.success) {
    throw new TypeError(`not a view target: ${z.prettifyError(parsed.error)}`);
  }
  return parsed.data;
};

export const formatViewHash = (target: ViewTarget): string => {
  const params = new URLSearchParams();
  params.append("view", target.view);
  for (const field of fields[target.view]) {
    const value = valueOf(target, field);
    if (value !== undefined) {
      params.append(field, String(value));
    }
  }
  return `#${params.toString()}`;
};

export type ParsedView =
  | { readonly kind: "none" }
  | { readonly kind: "target"; readonly target: ViewTarget; readonly hash: string }
  | { readonly kind: "invalid"; readonly hash: string };

const decode = (text: string): string | null => {
  try {
    return decodeURIComponent(text.replaceAll("+", " "));
  } catch {
    return null;
  }
};

const positive = /^[1-9]\d*$/;

export const parseViewHash = (hash: string): ParsedView => {
  const body = hash.startsWith("#") ? hash.slice(1) : hash;
  if (body === "") {
    return { kind: "none" };
  }
  const invalid: ParsedView = { kind: "invalid", hash };
  const pairs = new Map<string, string>();
  for (const part of body.split("&")) {
    const at = part.indexOf("=");
    const key = at > 0 ? decode(part.slice(0, at)) : null;
    const value = at > 0 ? decode(part.slice(at + 1)) : null;
    if (key === null || value === null || pairs.has(key)) {
      return invalid;
    }
    pairs.set(key, value);
  }
  const view = pairs.get("view");
  if (view === undefined || !isViewKind(view)) {
    return invalid;
  }
  const allowed = ["view", ...fields[view]];
  if ([...pairs.keys()].some((key) => !allowed.includes(key))) {
    return invalid;
  }
  const candidate: Record<string, string | number> = Object.fromEntries(pairs);
  const version = pairs.get("version");
  if (version !== undefined) {
    if (!positive.test(version)) {
      return invalid;
    }
    candidate["version"] = Number(version);
  }
  const parsed = ViewTargetSchema.safeParse(candidate);
  if (!parsed.success) {
    return invalid;
  }
  return { kind: "target", target: parsed.data, hash: formatViewHash(parsed.data) };
};

export const itemKeyOf = (target: ViewTarget): string =>
  JSON.stringify([target.view, ...identity[target.view].map((field) => valueOf(target, field) ?? null)]);

export type PageId = "config" | "telemetry";

export type FixedClassId = "session" | "review" | "presentation" | "goal" | "bash" | "job";

export type Place = { readonly kind: "class"; readonly id: string } | { readonly kind: "page"; readonly id: PageId };

export const pluginClassId = (pluginId: string, viewId: string): string => `plugin:${pluginId}/${viewId}`;

const classOf: Readonly<Record<Exclude<ViewKind, "report" | "plugin" | PageId>, FixedClassId>> = Object.freeze({
  goal: "goal",
  journal: "goal",
  session: "session",
  job: "job",
  terminal: "bash",
});

export const placeOf = (target: ViewTarget, reportKind: ReportKind | null): Place => {
  switch (target.view) {
    case "config":
    case "telemetry":
      return { kind: "page", id: target.view };
    case "plugin":
      return { kind: "class", id: pluginClassId(target.plugin_id, target.view_id) };
    case "report":
      if (reportKind === null) {
        throw new TypeError(`report ${target.report_id} has no known kind to place it by`);
      }
      return { kind: "class", id: reportKind };
    default:
      return { kind: "class", id: classOf[target.view] };
  }
};

export const placeKey = (place: Place): string => `${place.kind}:${place.id}`;

export const remountsOn = (from: ViewTarget, to: ViewTarget): boolean =>
  from.view !== "session" && itemKeyOf(from) !== itemKeyOf(to);
