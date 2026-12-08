import { HOST_API_VERSION } from "@ail/ui-sdk";
import type { ComponentType } from "react";
import type { ListedPlugin, PluginCode, PluginPorts, PluginStage } from "../runtime/plugins.ts";
import { hostApiAccepts, parseManifest } from "./manifest.ts";
import type { Manifest } from "./manifest.ts";

export interface LoadFailure {
  readonly stage: PluginStage;
  readonly code: PluginCode;
  readonly message: string;
}

export interface Registered {
  readonly views: Readonly<Record<string, ComponentType>>;
  readonly shellSlots: Readonly<Record<string, ComponentType>>;
  readonly roots: Readonly<Record<string, ComponentType>>;
}

export type LoadOutcome =
  | { readonly ok: true; readonly manifest: Manifest; readonly registered: Registered }
  | { readonly ok: false; readonly failure: LoadFailure };

export interface PluginContext {
  readonly pluginId: string;
  readonly baseUrl: string;
  readonly hostApiVersion: string;
}

const RETURN_KEYS: readonly string[] = Object.freeze(["views", "themes", "shellSlots"]);

class ContractMismatch extends Error {}

const messageOf = (error: unknown): string => (error instanceof Error ? error.message : String(error));

const recordOf = (value: unknown): Readonly<Record<string, unknown>> | null =>
  typeof value === "object" && value !== null && !Array.isArray(value) ? (value as Readonly<Record<string, unknown>>) : null;

const isComponent = (value: unknown): value is ComponentType =>
  typeof value === "function" || typeof recordOf(value)?.["$$typeof"] === "symbol";

const exactKeys = (what: string, given: Readonly<Record<string, unknown>>, declared: readonly string[]): void => {
  const keys = Object.keys(given);
  const missing = declared.filter((id) => !keys.includes(id));
  const extra = keys.filter((key) => !declared.includes(key));
  if (missing.length > 0 || extra.length > 0) {
    const parts = [
      missing.length > 0 ? `missing ${missing.join(", ")}` : null,
      extra.length > 0 ? `not declared ${extra.join(", ")}` : null,
    ].filter((part) => part !== null);
    throw new ContractMismatch(`register() ${what} does not match the manifest: ${parts.join("; ")}`);
  }
};

const components = (what: string, given: unknown, declared: readonly string[]): Readonly<Record<string, ComponentType>> => {
  if (given === undefined && declared.length === 0) {
    return {};
  }
  const record = recordOf(given);
  if (record === null) {
    throw new ContractMismatch(`register() returned ${what} that is not an object of components`);
  }
  exactKeys(what, record, declared);
  return Object.fromEntries(
    declared.map((id) => {
      const component = record[id];
      if (!isComponent(component)) {
        throw new ContractMismatch(`register() ${what}.${id} is not a component`);
      }
      return [id, component];
    }),
  );
};

const themeRoots = (given: unknown, declared: readonly string[]): Readonly<Record<string, ComponentType>> => {
  if (given === undefined && declared.length === 0) {
    return {};
  }
  const record = recordOf(given);
  if (record === null) {
    throw new ContractMismatch("register() returned themes that is not an object");
  }
  exactKeys("themes", record, declared);
  return Object.fromEntries(
    declared.map((id) => {
      const entry = recordOf(record[id]);
      if (entry === null) {
        throw new ContractMismatch(`register() themes.${id} is not {Root}`);
      }
      exactKeys(`themes.${id}`, entry, ["Root"]);
      const root = entry["Root"];
      if (!isComponent(root)) {
        throw new ContractMismatch(`register() themes.${id}.Root is not a component`);
      }
      return [id, root];
    }),
  );
};

const matchRegistration = (manifest: Manifest, returned: unknown): Registered => {
  const record = recordOf(returned);
  if (record === null) {
    throw new ContractMismatch("register() did not return an object {views?, themes?, shellSlots?}");
  }
  const unknown = Object.keys(record).filter((key) => !RETURN_KEYS.includes(key));
  if (unknown.length > 0) {
    throw new ContractMismatch(`register() returned unknown keys ${unknown.join(", ")}`);
  }
  const { views, themes, shellSlots } = manifest.contributes;
  return {
    views: components("views", record["views"], views.map((view) => view.id)),
    shellSlots: components("shellSlots", record["shellSlots"], shellSlots.map((slot) => slot.id)),
    roots: themeRoots(
      record["themes"],
      themes.filter((theme) => theme.layout !== "skin").map((theme) => theme.id),
    ),
  };
};

const failed = (stage: PluginStage, code: PluginCode, message: string): LoadOutcome => ({
  ok: false,
  failure: { stage, code, message },
});

export const loadPlugin = async (item: ListedPlugin, ports: Pick<PluginPorts, "importModule">): Promise<LoadOutcome> => {
  let manifest: Manifest;
  try {
    manifest = parseManifest(item.id, item.manifest);
  } catch (error) {
    return failed("manifest", "PLUGIN_MANIFEST_INVALID", messageOf(error));
  }
  if (!hostApiAccepts(manifest.hostApiVersion, HOST_API_VERSION)) {
    return failed(
      "compatibility",
      "PLUGIN_HOST_API_INCOMPATIBLE",
      `hostApiVersion ${manifest.hostApiVersion} does not accept the shell's @ail/ui-sdk ${HOST_API_VERSION}`,
    );
  }
  let module: unknown;
  try {
    module = await ports.importModule(`${item.base_url}${manifest.entry}`);
  } catch (error) {
    return failed("import", "PLUGIN_IMPORT_FAILED", `${item.base_url}${manifest.entry}: ${messageOf(error)}`);
  }
  const register = recordOf(module)?.["register"];
  if (typeof register !== "function") {
    return failed("contract", "PLUGIN_CONTRACT_MISMATCH", `${manifest.entry} does not export a register function`);
  }
  const context: PluginContext = Object.freeze({ pluginId: item.id, baseUrl: item.base_url, hostApiVersion: HOST_API_VERSION });
  let returned: unknown;
  try {
    returned = (register as (context: PluginContext) => unknown)(context);
  } catch (error) {
    return failed("register", "PLUGIN_REGISTER_THREW", messageOf(error));
  }
  try {
    return { ok: true, manifest, registered: matchRegistration(manifest, returned) };
  } catch (error) {
    if (error instanceof ContractMismatch) {
      return failed("register", "PLUGIN_CONTRACT_MISMATCH", error.message);
    }
    throw error;
  }
};
