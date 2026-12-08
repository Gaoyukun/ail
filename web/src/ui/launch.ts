import type { GoalKind } from "../runtime/reads.tsx";
import { formInputs } from "./schema-form.ts";
import type { FieldError, InputValue, RawValues, SchemaForm } from "./schema-form.ts";

export interface LaunchDraft {
  readonly kind: GoalKind;
  readonly project: string;
  readonly title: string;
  readonly request: string;
  readonly template: string;
  readonly form: SchemaForm | null;
  readonly values: RawValues;
}

export interface LaunchBody {
  readonly kind: GoalKind;
  readonly project: string;
  readonly title: string;
  readonly request?: string;
  readonly template?: string;
  readonly inputs?: Readonly<Record<string, InputValue>>;
}

export type LaunchMissing = "project" | "title" | "template" | "inputs";

export type LaunchResult =
  | { readonly ok: true; readonly body: LaunchBody }
  | {
      readonly ok: false;
      readonly missing: readonly LaunchMissing[];
      readonly fields: Readonly<Record<string, FieldError>>;
    };

export const emptyDraft = (kind: GoalKind): LaunchDraft => ({
  kind,
  project: "",
  title: "",
  request: "",
  template: "",
  form: null,
  values: {},
});

export const launchBody = (draft: LaunchDraft): LaunchResult => {
  const missing: LaunchMissing[] = [];
  if (draft.project === "") {
    missing.push("project");
  }
  const title = draft.title.trim();
  if (title === "") {
    missing.push("title");
  }
  if (draft.kind !== "Playbook") {
    const request = draft.request.trim();
    return missing.length > 0
      ? { ok: false, missing, fields: {} }
      : {
          ok: true,
          body: { kind: draft.kind, project: draft.project, title, ...(request === "" ? {} : { request }) },
        };
  }
  if (draft.template === "") {
    missing.push("template");
  }
  if (draft.form?.kind !== "form") {
    if (draft.template !== "") {
      missing.push("inputs");
    }
    return { ok: false, missing, fields: {} };
  }
  const inputs = formInputs(draft.form.fields, draft.values);
  if (!inputs.ok || missing.length > 0) {
    return { ok: false, missing, fields: inputs.ok ? {} : inputs.errors };
  }
  return {
    ok: true,
    body: { kind: "Playbook", project: draft.project, title, template: draft.template, inputs: inputs.inputs },
  };
};
