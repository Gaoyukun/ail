import { useState } from "react";
import type { FormEvent } from "react";
import { useWords } from "../i18n/index.ts";
import { useDeskCommands, useRuntime } from "../runtime/react.tsx";
import { GOAL_KINDS, useRead } from "../runtime/reads.tsx";
import type { CatalogData, GoalKind, Project } from "../runtime/reads.tsx";
import { ControlOnly } from "./ControlOnly.tsx";
import { ErrorAlert } from "./ErrorAlert.tsx";
import type { ScopeProps } from "./contributions.ts";
import { Dialog } from "./overlays.tsx";
import { useNavigation, useTabOverlayState } from "./primitives.ts";
import styles from "./launch.module.css";
import { emptyDraft, launchBody } from "./launch.ts";
import type { LaunchDraft, LaunchMissing } from "./launch.ts";
import { initialValues, schemaForm } from "./schema-form.ts";
import type { FieldError, FormField, RawValues } from "./schema-form.ts";
import { LAUNCH_WORDS } from "./launch-words.ts";

const NO_PROJECTS: readonly Project[] = Object.freeze([]);

const NO_TEMPLATES: readonly CatalogData["goals"][number][] = Object.freeze([]);

const InputField = ({
  field,
  value,
  error,
  onChange,
}: {
  readonly field: FormField;
  readonly value: string | boolean | undefined;
  readonly error: FieldError | undefined;
  readonly onChange: (value: string | boolean) => void;
}) => {
  const { t } = useWords(LAUNCH_WORDS);
  const label = field.title ?? field.name;
  const control = (() => {
    switch (field.kind) {
      case "boolean":
        return (
          <input
            type="checkbox"
            name={field.name}
            checked={value === true}
            onChange={(event) => onChange(event.currentTarget.checked)}
          />
        );
      case "enum":
        return (
          <select name={field.name} value={typeof value === "string" ? value : ""} onChange={(event) => onChange(event.currentTarget.value)}>
            <option value="">{t("launch.choose")}</option>
            {field.options.map((option) => (
              <option key={option} value={option}>
                {option}
              </option>
            ))}
          </select>
        );
      case "integer":
      case "number":
      case "string":
        return (
          <input
            type="text"
            name={field.name}
            inputMode={field.kind === "integer" ? "numeric" : field.kind === "number" ? "decimal" : "text"}
            value={typeof value === "string" ? value : ""}
            onChange={(event) => onChange(event.currentTarget.value)}
          />
        );
    }
  })();
  return (
    <label className={styles.field} data-input-field={field.name} data-input-kind={field.kind}>
      <span>
        {label}
        {field.required ? " *" : ""}
      </span>
      {control}
      {field.description === null ? null : <span className={styles.muted}>{field.description}</span>}
      {error === undefined ? null : (
        <span role="alert" className={styles.fieldError} data-field-error={error}>
          {t(`launch.error.${error}`)}
        </span>
      )}
    </label>
  );
};

const MissingHint = ({ missing, name }: { readonly missing: readonly LaunchMissing[]; readonly name: LaunchMissing }) => {
  const { t } = useWords(LAUNCH_WORDS);
  return missing.includes(name) ? (
    <span role="alert" className={styles.fieldError} data-missing={name}>
      {t("launch.missing")}
    </span>
  ) : null;
};

const LaunchForm = ({ onDone }: { readonly onDone: () => void }) => {
  const { t } = useWords(LAUNCH_WORDS);
  const commands = useDeskCommands();
  const { log } = useRuntime();
  const navigate = useNavigation();
  const projects = useRead("ProjectList", { params: {}, query: {}, body: null });
  const catalog = useRead("Catalog", { params: {}, query: {}, body: null });
  const [draft, setDraft] = useState<LaunchDraft>(() => emptyDraft("Story"));
  const [missing, setMissing] = useState<readonly LaunchMissing[]>([]);
  const [fieldErrors, setFieldErrors] = useState<Readonly<Record<string, FieldError>>>({});
  const [busy, setBusy] = useState(false);
  const [failure, setFailure] = useState<unknown>(null);
  const projectItems = projects.status === "ready" ? projects.data.items.filter((project) => !project.archived) : NO_PROJECTS;
  const templates = catalog.status === "ready" ? catalog.data.goals : NO_TEMPLATES;

  const update = (change: Partial<LaunchDraft>): void => setDraft((current) => ({ ...current, ...change }));

  const chooseTemplate = (template: string): void => {
    const found = templates.find((item) => item.ref === template);
    const form = found === undefined ? null : schemaForm(found.input_schema);
    if (form?.kind === "unsupported") {
      log("warn", "launch.input_schema_unsupported", { template, path: form.path, reason: form.reason });
    }
    update({ template, form, values: form?.kind === "form" ? initialValues(form.fields) : {} });
    setFieldErrors({});
  };

  const setValue = (name: string, value: string | boolean): void =>
    setDraft((current) => ({ ...current, values: { ...current.values, [name]: value } satisfies RawValues }));

  const submit = async (event: FormEvent<HTMLFormElement>): Promise<void> => {
    event.preventDefault();
    const built = launchBody(draft);
    if (!built.ok) {
      setMissing(built.missing);
      setFieldErrors(built.fields);
      return;
    }
    setMissing([]);
    setFieldErrors({});
    setFailure(null);
    setBusy(true);
    try {
      const receipt = await commands.createGoal({ params: {}, query: {}, body: built.body });
      setDraft(emptyDraft(draft.kind));
      navigate({ view: "goal", goal_id: receipt.goal_id });
      onDone();
    } catch (error) {
      setFailure(error);
    } finally {
      setBusy(false);
    }
  };

  const kindButton = (kind: GoalKind) => (
    <button
      key={kind}
      type="button"
      aria-pressed={draft.kind === kind}
      data-launch-kind={kind}
      onClick={() => {
        setDraft({ ...emptyDraft(kind), project: draft.project, title: draft.title });
        setMissing([]);
        setFieldErrors({});
      }}
    >
      {kind}
    </button>
  );

  return (
    <form
      className={styles.launch}
      data-launch={draft.kind}
      onSubmit={(event) => {
        void submit(event);
      }}
    >
      <div role="group" aria-label={t("launch.kind")} className={styles.kinds}>
        {GOAL_KINDS.map(kindButton)}
      </div>
      {projects.status === "error" ? <ErrorAlert error={projects.error} /> : null}
      {catalog.status === "error" ? <ErrorAlert error={catalog.error} /> : null}
      {projects.status === "loading" || catalog.status === "loading" ? <p role="status">{t("launch.loading")}</p> : null}
      <label className={styles.field}>
        <span>{t("launch.project")} *</span>
        <select name="project" value={draft.project} onChange={(event) => update({ project: event.currentTarget.value })}>
          <option value="">{t("launch.choose")}</option>
          {projectItems.map((project) => (
            <option key={project.name} value={project.name}>
              {project.name}
            </option>
          ))}
        </select>
        <MissingHint missing={missing} name="project" />
      </label>
      {draft.kind === "Playbook" ? (
        <label className={styles.field}>
          <span>{t("launch.template")} *</span>
          <select name="template" value={draft.template} onChange={(event) => chooseTemplate(event.currentTarget.value)}>
            <option value="">{templates.length === 0 ? t("launch.no_templates") : t("launch.choose")}</option>
            {templates.map((template) => (
              <option key={template.ref} value={template.ref}>
                {template.ref}
              </option>
            ))}
          </select>
          <MissingHint missing={missing} name="template" />
        </label>
      ) : null}
      <label className={styles.field}>
        <span>{t("launch.title")} *</span>
        <input type="text" name="title" value={draft.title} onChange={(event) => update({ title: event.currentTarget.value })} />
        <MissingHint missing={missing} name="title" />
      </label>
      {draft.kind === "Playbook" ? null : (
        <label className={styles.field}>
          <span>{t("launch.request")}</span>
          <textarea name="request" rows={4} value={draft.request} onChange={(event) => update({ request: event.currentTarget.value })} />
        </label>
      )}
      {draft.kind === "Playbook" && draft.form?.kind === "unsupported" ? (
        <div role="alert" className={styles.unsupported} data-schema-unsupported={draft.form.path}>
          <strong>{t("launch.unsupported")}</strong> <code>{draft.template}</code> <code>{draft.form.path}</code>{" "}
          <span>{draft.form.reason}</span>
        </div>
      ) : null}
      {draft.kind === "Playbook" && draft.form?.kind === "form" ? (
        <fieldset className={styles.inputs} data-inputs={draft.template}>
          <legend>{t("launch.inputs")}</legend>
          {draft.form.fields.length === 0 ? <p className={styles.muted}>{t("launch.no_inputs")}</p> : null}
          {draft.form.fields.map((field) => (
            <InputField
              key={field.name}
              field={field}
              value={draft.values[field.name]}
              error={fieldErrors[field.name]}
              onChange={(value) => setValue(field.name, value)}
            />
          ))}
        </fieldset>
      ) : null}
      {failure === null ? null : <ErrorAlert error={failure} />}
      <button
        type="submit"
        data-write="goal.create"
        data-variant="primary"
        disabled={busy || (draft.kind === "Playbook" && draft.form?.kind === "unsupported")}
      >
        {busy ? t("launch.submitting") : t("launch.submit")}
      </button>
    </form>
  );
};

export const LaunchAction = ({ tabId }: ScopeProps) => {
  const { t } = useWords(LAUNCH_WORDS);
  const [open, setOpen] = useTabOverlayState(tabId);
  return (
    <ControlOnly>
      <button type="button" data-launch-goal={tabId} onClick={() => setOpen(true)}>
        {t("launch.open")}
      </button>
      <Dialog open={open} onOpenChange={setOpen} title={t("launch.dialog")}>
        <LaunchForm onDone={() => setOpen(false)} />
      </Dialog>
    </ControlOnly>
  );
};
