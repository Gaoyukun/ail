export type SectionId = "preferences" | "clients" | "main-repo" | "catalog" | "cfg" | "models" | "docs" | "plugins";

export type GroupId = "prefs" | "desk" | "records";

export interface NavGroup {
  readonly id: GroupId;
  readonly sections: readonly SectionId[];
}

const GROUPS: readonly NavGroup[] = Object.freeze([
  { id: "prefs", sections: ["preferences"] },
  { id: "desk", sections: ["clients", "main-repo", "catalog", "cfg", "models"] },
  { id: "records", sections: ["docs", "plugins"] },
]);

const CONTROL_ONLY: readonly SectionId[] = Object.freeze(["preferences", "cfg", "models"]);

export const CONFIG_NARROW_QUERY = "(max-width: 760px)";

export const configGroups = (control: boolean): readonly NavGroup[] =>
  control
    ? GROUPS
    : GROUPS.map((group) => ({ ...group, sections: group.sections.filter((section) => !CONTROL_ONLY.includes(section)) })).filter(
        (group) => group.sections.length > 0,
      );
