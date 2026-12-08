import { useWorld } from "@ail/ui-sdk";
import type { WorldSnapshot } from "@ail/ui-sdk";
import { useState } from "react";
import { useWords } from "../../i18n/index.ts";
import { useDeskCommands } from "../../runtime/react.tsx";
import { useRead } from "../../runtime/reads.tsx";
import type { ReadOutput } from "../../runtime/reads.tsx";
import type { Client } from "../../runtime/views.tsx";
import { ControlOnly } from "../../ui/ControlOnly.tsx";
import { ErrorAlert } from "../../ui/ErrorAlert.tsx";
import { RelativeTime } from "../../ui/RelativeTime.tsx";
import { registerBody, registerReady } from "./main-repo.ts";
import type { RegisterForm } from "./main-repo.ts";
import styles from "./config.module.css";
import { Block } from "./parts.tsx";
import { CONFIG_WORDS } from "./words.ts";

type MainRepo = ReadOutput<"MainRepo">;

const selectClients = (world: WorldSnapshot): readonly Client[] => world.clients;

const Commits = ({ commits }: { readonly commits: Readonly<Record<string, string>> }) => (
  <ul className={styles.plain}>
    {Object.entries(commits).map(([project, commit]) => (
      <li key={project}>
        {project}: <code className={styles.id}>{commit}</code>
      </li>
    ))}
  </ul>
);

const Rejected = ({ rejected }: { readonly rejected: NonNullable<MainRepo["rejected"]> }) => {
  const { t } = useWords(CONFIG_WORDS);
  return (
    <div role="alert" className={styles.rejected} data-main-rejected={rejected.id}>
      <strong>
        {t("main.rejected")} #{rejected.id} · <RelativeTime at={rejected.received_at} />
      </strong>
      <Commits commits={rejected.commits} />
      <table className={styles.table}>
        <thead>
          <tr>
            <th>{t("main.file")}</th>
            <th>{t("main.key")}</th>
            <th>{t("main.code")}</th>
            <th>{t("main.message")}</th>
          </tr>
        </thead>
        <tbody>
          {rejected.errors.map((issue) => (
            <tr key={`${issue.file}|${issue.key}|${issue.code}|${issue.message}`} data-code={issue.code}>
              <td>
                <code>{issue.file}</code>
              </td>
              <td>
                <code>{issue.key}</code>
              </td>
              <td>
                <code>{issue.code}</code>
              </td>
              <td className={styles.message}>{issue.message}</td>
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
};

const RegisterMainRepo = () => {
  const { t } = useWords(CONFIG_WORDS);
  const commands = useDeskCommands();
  const online = useWorld(selectClients).filter((client) => client.state === "online");
  const [form, setForm] = useState<RegisterForm>({ client: "", name: "", remote: "" });
  const [failure, setFailure] = useState<unknown>(null);
  const [busy, setBusy] = useState(false);
  const chosen = online.some((client) => client.name === form.client) ? form : { ...form, client: online[0]?.name ?? "" };
  const change = (patch: Partial<RegisterForm>): void => setForm((current) => ({ ...current, ...patch }));
  const submit = async (): Promise<void> => {
    setBusy(true);
    setFailure(null);
    try {
      await commands.registerMainRepo({ params: {}, query: {}, body: registerBody(chosen) });
    } catch (error) {
      setFailure(error);
    } finally {
      setBusy(false);
    }
  };
  return (
    <form
      className={styles.form}
      data-write="main_repo.register"
      data-main-register=""
      onSubmit={(event) => {
        event.preventDefault();
        if (registerReady(chosen) && !busy) {
          void submit();
        }
      }}
    >
      <h4 className={styles.groupTitle}>{t("main.register")}</h4>
      {online.length === 0 ? <p className={styles.empty}>{t("main.no_online")}</p> : null}
      <label className={styles.field}>
        <span>{t("main.client")}</span>
        <select value={chosen.client} onChange={(event) => change({ client: event.target.value })} data-field="client">
          {online.map((client) => (
            <option key={client.name} value={client.name}>
              {client.name}
            </option>
          ))}
        </select>
      </label>
      <label className={styles.field}>
        <span>{t("main.name")}</span>
        <input value={chosen.name} onChange={(event) => change({ name: event.target.value })} data-field="name" />
      </label>
      <label className={styles.field}>
        <span>{t("main.remote")}</span>
        <input
          value={chosen.remote}
          placeholder={t("main.optional")}
          onChange={(event) => change({ remote: event.target.value })}
          data-field="remote"
        />
      </label>
      <div className={styles.actions}>
        <button type="submit" data-variant="primary" disabled={!registerReady(chosen) || busy} data-register="">
          {t("main.register_submit")}
        </button>
      </div>
      {failure === null ? null : <ErrorAlert error={failure} />}
    </form>
  );
};

const Facts = ({ repo }: { readonly repo: MainRepo }) => {
  const { t } = useWords(CONFIG_WORDS);
  return (
    <dl className={styles.facts} data-main-repo={repo.name ?? ""}>
      <dt>{t("main.name")}</dt>
      <dd>{repo.name === null ? t("main.unregistered") : <code>{repo.name}</code>}</dd>
      <dt>{t("main.client")}</dt>
      <dd>{repo.client ?? t("config.none")}</dd>
      <dt>{t("main.remote")}</dt>
      <dd>{repo.remote === null ? t("config.none") : <code className={styles.message}>{repo.remote}</code>}</dd>
      <dt>{t("main.snapshot")}</dt>
      <dd data-main-snapshot={repo.snapshot?.id ?? ""}>
        {repo.snapshot === null ? (
          t("config.none")
        ) : (
          <>
            #{repo.snapshot.id} · <RelativeTime at={repo.snapshot.received_at} /> · {repo.snapshot.files.length} {t("main.files")}
            <Commits commits={repo.snapshot.commits} />
          </>
        )}
      </dd>
    </dl>
  );
};

export const MainRepoSection = () => {
  const { t } = useWords(CONFIG_WORDS);
  const repo = useRead("MainRepo", { params: {}, query: {}, body: null });
  return (
    <Block id="main-repo">
      {repo.status === "loading" ? <p className={styles.empty}>{t("config.loading")}</p> : null}
      {repo.status === "error" ? <ErrorAlert error={repo.error} /> : null}
      {repo.status === "ready" ? (
        <>
          <Facts repo={repo.data} />
          {repo.data.rejected === null ? null : <Rejected rejected={repo.data.rejected} />}
          {repo.data.name === null ? (
            <ControlOnly>
              <RegisterMainRepo />
            </ControlOnly>
          ) : null}
        </>
      ) : null}
    </Block>
  );
};
