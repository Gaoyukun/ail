import { describe, expect, it } from "vitest";
import { emptyDraft, launchBody } from "../../src/ui/launch.ts";
import type { LaunchDraft } from "../../src/ui/launch.ts";
import { initialValues, schemaForm } from "../../src/ui/schema-form.ts";

const SCHEMA = Object.freeze({
  type: "object",
  additionalProperties: false,
  required: ["target", "count"],
  properties: {
    target: { type: "string", title: "Target", description: "what to work on" },
    mode: { type: "string", enum: ["fast", "careful"], default: "careful" },
    count: { type: "integer" },
    ratio: { type: "number", default: 0.5 },
    dry_run: { type: "boolean", default: true },
  },
});

const playbook = (schema: unknown, values: Readonly<Record<string, string | boolean>> = {}): LaunchDraft => {
  const form = schemaForm(schema);
  return {
    ...emptyDraft("Playbook"),
    project: "main",
    title: " Run it ",
    template: "tools/two-step",
    form,
    values: { ...(form.kind === "form" ? initialValues(form.fields) : {}), ...values },
  };
};

describe("f_9_board_launch", () => {
  it("f_9_story_and_epic_bodies_need_project_and_title", () => {
    expect(launchBody({ ...emptyDraft("Story"), title: " " })).toEqual({ ok: false, missing: ["project", "title"], fields: {} });
    expect(launchBody({ ...emptyDraft("Story"), project: "main", title: " Fix it ", request: "  " })).toEqual({
      ok: true,
      body: { kind: "Story", project: "main", title: "Fix it" },
    });
    expect(launchBody({ ...emptyDraft("Epic"), project: "main", title: "Plan", request: " the plan " })).toEqual({
      ok: true,
      body: { kind: "Epic", project: "main", title: "Plan", request: "the plan" },
    });
  });

  it("f_9_an_object_schema_without_properties_launches_with_empty_inputs", () => {
    expect(launchBody(playbook({ type: "object" }))).toEqual({
      ok: true,
      body: { kind: "Playbook", project: "main", title: "Run it", template: "tools/two-step", inputs: {} },
    });
  });

  it("f_9_playbook_inputs_follow_the_schema_types_and_defaults", () => {
    const form = schemaForm(SCHEMA);
    expect(form.kind === "form" ? form.fields.map((field) => [field.name, field.kind, field.required, field.initial]) : form).toEqual([
      ["target", "string", true, ""],
      ["mode", "enum", false, "careful"],
      ["count", "integer", true, ""],
      ["ratio", "number", false, "0.5"],
      ["dry_run", "boolean", false, true],
    ]);
    expect(launchBody(playbook(SCHEMA, { target: "api", count: " 42 ", ratio: "1.5e1", dry_run: false }))).toEqual({
      ok: true,
      body: {
        kind: "Playbook",
        project: "main",
        title: "Run it",
        template: "tools/two-step",
        inputs: { target: "api", mode: "careful", count: 42, ratio: 15, dry_run: false },
      },
    });
    expect(launchBody(playbook(SCHEMA, { target: "", count: "4.2", ratio: "x" }))).toEqual({
      ok: false,
      missing: [],
      fields: { target: "required", count: "integer", ratio: "number" },
    });
  });

  it("f_9_unsupported_schemas_name_the_keyword_path_and_block_the_launch", () => {
    expect(schemaForm({ type: "array" })).toMatchObject({ kind: "unsupported", path: "type" });
    expect(schemaForm({ type: "object", anyOf: [] })).toMatchObject({ kind: "unsupported", path: "anyOf" });
    expect(schemaForm({ type: "object", additionalProperties: true })).toMatchObject({ kind: "unsupported", path: "additionalProperties" });
    expect(schemaForm({ type: "object", properties: { list: { type: "array" } } })).toMatchObject({
      kind: "unsupported",
      path: "properties.list.type",
    });
    expect(schemaForm({ type: "object", properties: { name: { type: "string", pattern: "^a" } } })).toMatchObject({
      kind: "unsupported",
      path: "properties.name.pattern",
    });
    expect(schemaForm({ type: "object", properties: { size: { type: "integer", default: 1.5 } } })).toMatchObject({
      kind: "unsupported",
      path: "properties.size.default",
    });
    expect(schemaForm({ type: "object", required: ["ghost"], properties: {} })).toMatchObject({ kind: "unsupported", path: "required" });
    expect(launchBody(playbook({ type: "array" }))).toEqual({ ok: false, missing: ["inputs"], fields: {} });
    expect(launchBody({ ...emptyDraft("Playbook"), project: "main", title: "x" })).toEqual({
      ok: false,
      missing: ["template"],
      fields: {},
    });
  });
});
