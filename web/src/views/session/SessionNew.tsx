import { useWorld } from "@ail/ui-sdk";
import type { WorldSnapshot } from "@ail/ui-sdk";
import { useState } from "react";
import { useWords } from "../../i18n/index.ts";
import { useDeskCommands } from "../../runtime/react.tsx";
import { useRead } from "../../runtime/reads.tsx";
import type { CatalogData } from "../../runtime/reads.tsx";
import { useHarnessAliases, useHarnessEnabled, useRememberFolder } from "../../runtime/views.tsx";
import type { Client, Session } from "../../runtime/views.tsx";
import { ControlOnly } from "../../ui/ControlOnly.tsx";
import { ErrorAlert } from "../../ui/ErrorAlert.tsx";
import { MachineFolderPicker } from "../../ui/picker.tsx";
import type { PickedPlace } from "../../ui/picker.tsx";
import { useNavigation } from "../../ui/primitives.ts";
import { aliasOf } from "./derive.ts";
import { harnessChoices, sessionCreateBody, settingChoices } from "./launch.ts";
import type { LaunchForm, Place, Settings } from "./launch.ts";
import styles from "./session.module.css";
import { SessionTable } from "./SessionTable.tsx";
import { SESSION_WORDS } from "./words.ts";

const selectClients = (world: WorldSnapshot): readonly Client[] => world.clients;

const selectSessions = (world: WorldSnapshot): readonly Session[] => world.sessions;

const SETTING_KEYS = Object.freeze(["mode", "model", "thinking"] as const);

const NO_SETTINGS: Settings = Object.freeze({ mode: "", model: "", thinking: "" });

const placeOf = (picked: PickedPlace): Place =>
  picked.kind === "project" ? { kind: "project", project: picked.project } : { kind: "folder", folder: { client: picked.client, path: picked.path } };

interface PickedHarnessProps {
  readonly harness: string;
  readonly picked: PickedPlace;
  readonly clients: readonly Client[];
  readonly catalog: CatalogData;
}

const PickedHarness = ({ harness, picked, clients, catalog }: PickedHarnessProps) => {
  const { t } = useWords(SESSION_WORDS);
  const commands = useDeskCommands();
  const navigate = useNavigation();
  const remember = useRememberFolder();
  const aliases = useHarnessAliases();
  const sessions = useWorld(selectSessions);
  const [settings, setSettings] = useState<Settings>(NO_SETTINGS);
  const [machines, setMachines] = useState<readonly string[]>([]);
  const [pending, setPending] = useState(false);
  const [error, setError] = useState<unknown>(null);
  const choices = settingChoices(harness, sessions, catalog);
  const name = aliasOf(aliases, harness) ?? harness;
  const others = clients.filter((client) => client.name !== picked.client);
  const form: LaunchForm = { client: picked.client, harness, settings, place: placeOf(picked), machines };
  const submit = async (): Promise<void> => {
    setPending(true);
    setError(null);
    try {
      const created = await commands.createSession({ params: {}, query: {}, body: sessionCreateBody(form, clients) });
      if (picked.kind === "folder") {
        remember(picked.client, picked.path);
      }
      navigate({ view: "session", session_id: created.session_id });
    } catch (failure) {
      setError(failure);
    } finally {
      setPending(false);
    }
  };
  return (
    <form
      className={styles.picked}
      data-write="session.create"
      data-launch-form=""
      onSubmit={(event) => {
        event.preventDefault();
        if (!pending) {
          void submit();
        }
      }}
    >
      <div className={styles.fields}>
        {SETTING_KEYS.map((key) => (
          <label key={key} className={styles.filter}>
            <span>{t(`new.${key}`)}</span>
            <input
              list={`session-new-${key}`}
              value={settings[key]}
              placeholder={t("new.unpicked")}
              onChange={(event) => setSettings({ ...settings, [key]: event.target.value })}
              data-field={key}
            />
            <datalist id={`session-new-${key}`}>
              {choices[key].map((value) => (
                <option key={value} value={value} />
              ))}
            </datalist>
          </label>
        ))}
      </div>
      <fieldset className={styles.hosts} data-field="machines">
        <legend>{t("new.machine_set")}</legend>
        <label>
          <input type="checkbox" checked disabled />
          <span>
            <b>{picked.client}</b>
            {t("new.default_host")}
          </span>
          <code>{picked.kind === "folder" ? picked.path : `${t("new.project")} ${picked.project}`}</code>
        </label>
        {others.map((client) => {
          const can = client.online && client.home !== null;
          return (
            <label key={client.name} className={can ? undefined : styles.muted}>
              <input
                type="checkbox"
                disabled={!can}
                checked={can && machines.includes(client.name)}
                onChange={(event) =>
                  setMachines(event.target.checked ? [...machines, client.name] : machines.filter((item) => item !== client.name))
                }
                data-host={client.name}
              />
              <span>{client.name}</span>
              {!client.online ? <span>{t("new.offline")}</span> : client.home === null ? <span>{t("new.no_home")}</span> : <code>{client.home}</code>}
            </label>
          );
        })}
      </fieldset>
      {error === null ? null : <ErrorAlert error={error} />}
      <div>
        <button type="submit" data-variant="primary" disabled={pending} title={harness} data-create="">
          {pending ? t("new.opening") : t("new.open").replace("{name}", name)}
        </button>
      </div>
    </form>
  );
};

const HarnessStep = ({ picked, client, clients }: { readonly picked: PickedPlace; readonly client: Client; readonly clients: readonly Client[] }) => {
  const { t } = useWords(SESSION_WORDS);
  const aliases = useHarnessAliases();
  const catalog = useRead("Catalog", { params: {}, query: {}, body: null });
  const enabled = useHarnessEnabled(client.name);
  const [chosen, setChosen] = useState<string | null>(null);
  const choices = catalog.status === "ready" && enabled.status === "ready" ? harnessChoices(client, catalog.data.harnesses, enabled.value) : [];
  const harness = chosen !== null && choices.includes(chosen) ? chosen : null;
  return (
    <section className={styles.step} aria-label={t("new.harness")}>
      <h3 className={styles.stepTitle}>
        {t("new.harness")}
        <span className={styles.stepAside}>
          {picked.kind === "folder" ? `${t("new.cwd")} ` : `${t("new.project")} `}
          <code>{picked.kind === "folder" ? picked.path : picked.project}</code>
        </span>
      </h3>
      {catalog.status === "error" ? <ErrorAlert error={catalog.error} /> : null}
      {enabled.status === "error" ? <ErrorAlert error={enabled.error} /> : null}
      {catalog.status === "ready" && enabled.status === "ready" && choices.length === 0 ? (
        <p className={styles.muted} data-no-harness="">
          {t("new.no_harness")}
        </p>
      ) : null}
      <div className={styles.choices} role="list">
        {choices.map((name) => (
          <button
            key={name}
            type="button"
            role="listitem"
            className={styles.choice}
            title={name}
            data-chosen={name === harness}
            data-harness={name}
            onClick={() => setChosen(name)}
          >
            <span className={styles.choiceName}>{aliasOf(aliases, name)}</span>
            <span className={styles.muted}>{t("new.hosted").replace("{host}", client.name)}</span>
          </button>
        ))}
      </div>
      {harness === null || catalog.status !== "ready" ? null : (
        <PickedHarness key={`${harness}:${picked.client}`} harness={harness} picked={picked} clients={clients} catalog={catalog.data} />
      )}
    </section>
  );
};

const NewSession = () => {
  const clients = useWorld(selectClients);
  const projects = useRead("ProjectList", { params: {}, query: {}, body: null });
  const listed = projects.status === "ready" ? projects.data.items.filter((project) => !project.archived) : [];
  return (
    <>
      {projects.status === "error" ? <ErrorAlert error={projects.error} /> : null}
      <MachineFolderPicker clients={clients} projects={listed}>
        {(picked, client) => (picked === null || client === null ? null : <HarnessStep picked={picked} client={client} clients={clients} />)}
      </MachineFolderPicker>
    </>
  );
};

export const SessionNew = () => (
  <div className={styles.newPage} data-session-new="">
    <ControlOnly>
      <NewSession />
    </ControlOnly>
    <SessionTable />
  </div>
);
