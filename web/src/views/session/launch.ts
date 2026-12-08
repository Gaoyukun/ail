import type { DeskCommands } from "../../runtime/react.tsx";
import type { Client, Permission, Session } from "../../runtime/views.tsx";

export const USER_PERMISSIONS: readonly Permission[] = Object.freeze([
  "workspace_read",
  "workspace_write",
  "event_emit",
  "assistant_call",
  "report_review",
  "report_present",
  "worktree_manage",
  "observe_board",
  "observe_detail",
  "observe_catalog",
  "spec_write",
  "workflow_verify",
]);

export const onlineClients = (clients: readonly Client[]): readonly Client[] => clients.filter((client) => client.online);

export const harnessChoices = (
  client: Pick<Client, "harnesses"> | undefined,
  catalog: readonly { readonly name: string }[],
  enabled: Readonly<Record<string, boolean>>,
): readonly string[] => {
  if (client === undefined) {
    return [];
  }
  const installed = new Set(client.harnesses.map((harness) => harness.name));
  return catalog.map((harness) => harness.name).filter((name) => installed.has(name) && enabled[name] !== false);
};

export interface Folder {
  readonly client: string;
  readonly path: string;
}

export type Place = { readonly kind: "none" } | { readonly kind: "project"; readonly project: string } | { readonly kind: "folder"; readonly folder: Folder };

export interface Settings {
  readonly mode: string;
  readonly model: string;
  readonly thinking: string;
}

export interface LaunchForm {
  readonly client: string;
  readonly harness: string;
  readonly settings: Settings;
  readonly place: Place;
  readonly machines: readonly string[];
}

export type SessionCreateBody = Parameters<DeskCommands["createSession"]>[0]["body"];

const filled = (value: string): string | null => (value.trim() === "" ? null : value.trim());

const settingsOf = (settings: Settings): { mode?: string; model?: string; thinking?: string } | null => {
  const mode = filled(settings.mode);
  const model = filled(settings.model);
  const thinking = filled(settings.thinking);
  if (mode === null && model === null && thinking === null) {
    return null;
  }
  return { ...(mode === null ? {} : { mode }), ...(model === null ? {} : { model }), ...(thinking === null ? {} : { thinking }) };
};

export const folderMachine = (form: Pick<LaunchForm, "client" | "place">): string | null =>
  form.place.kind === "folder" && form.place.folder.client !== form.client ? form.place.folder.client : null;

export const machineSet = (form: Pick<LaunchForm, "client" | "place" | "machines">): readonly string[] => {
  const extra = folderMachine(form);
  const chosen = form.machines.filter((name) => name !== form.client);
  return extra === null || chosen.includes(extra) ? chosen : [...chosen, extra];
};

export const sessionCreateBody = (form: LaunchForm, clients: readonly Pick<Client, "name" | "home">[]): SessionCreateBody => {
  const homeOf = (name: string): string => {
    const home = clients.find((client) => client.name === name)?.home ?? null;
    if (home === null) {
      throw new Error(`machine ${name} reports no home directory; it cannot join the machine set without a folder on it`);
    }
    return home;
  };
  const folder = form.place.kind === "folder" ? form.place.folder : null;
  const settings = settingsOf(form.settings);
  return {
    client: form.client,
    harness: form.harness,
    permissions: [...USER_PERMISSIONS],
    ...(form.place.kind === "project" ? { project: form.place.project } : {}),
    ...(settings === null ? {} : { settings }),
    ...(folder !== null && folder.client === form.client ? { cwd: folder.path } : {}),
    machines: machineSet(form).map((name) => ({ name, cwd: folder !== null && folder.client === name ? folder.path : homeOf(name) })),
  };
};

export interface SettingChoices {
  readonly mode: readonly string[];
  readonly model: readonly string[];
  readonly thinking: readonly string[];
}

export interface ChoiceCatalog {
  readonly harnesses: readonly { readonly name: string; readonly default_mode: string | null }[];
  readonly roles: readonly {
    readonly binding: { readonly harness: string; readonly model: string | null; readonly thinking: string | null } | null;
  }[];
}

const distinct = (values: readonly (string | null | undefined)[]): readonly string[] => [
  ...new Set(values.filter((value): value is string => value !== null && value !== undefined && value.trim() !== "")),
];

export const settingChoices = (harness: string, sessions: readonly Pick<Session, "harness" | "configs">[], catalog: ChoiceCatalog): SettingChoices => {
  const configs = sessions.filter((session) => session.harness === harness).flatMap((session) => session.configs);
  const offered = (category: Session["configs"][number]["category"]): readonly string[] =>
    configs.filter((config) => config.category === category).flatMap((config) => config.options.map((option) => option.id));
  const bindings = catalog.roles.flatMap((role) => (role.binding !== null && role.binding.harness === harness ? [role.binding] : []));
  return {
    mode: distinct([catalog.harnesses.find((item) => item.name === harness)?.default_mode, ...offered("mode")]),
    model: distinct([...offered("model"), ...bindings.map((binding) => binding.model)]),
    thinking: distinct([...offered("thought_level"), ...bindings.map((binding) => binding.thinking)]),
  };
};

export { childPath, directoryNames, listingNote, parentPath } from "../../ui/folders.ts";
