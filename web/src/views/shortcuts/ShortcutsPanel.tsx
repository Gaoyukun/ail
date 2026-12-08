import { useWorld } from "@ail/ui-sdk";
import type { WorldSnapshot } from "@ail/ui-sdk";
import { useState } from "react";
import { useWords } from "../../i18n/index.ts";
import { useDeskCommands, useTimeSetting, useTranscript } from "../../runtime/react.tsx";
import type { ErrorSummary } from "../../runtime/react.tsx";
import { useRead } from "../../runtime/reads.tsx";
import type { Client, Session } from "../../runtime/views.tsx";
import { ErrorAlert } from "../../ui/ErrorAlert.tsx";
import { useClock } from "../../ui/primitives.ts";
import { formatRecent } from "../../ui/RelativeTime.tsx";
import { lastLine, latestRun, runState, shortcutsByMachine } from "./derive.ts";
import type { RunState, Shortcut } from "./derive.ts";
import styles from "./shortcuts.module.css";
import { SHORTCUT_WORDS } from "./words.ts";

const NO_INPUT = Object.freeze({ params: {}, query: {}, body: null });

const selectClients = (world: WorldSnapshot): readonly Client[] => world.clients;

const selectSessions = (world: WorldSnapshot): readonly Session[] => world.sessions;

const StateText = ({ state }: { readonly state: RunState }) => {
  const { t } = useWords(SHORTCUT_WORDS);
  const time = useTimeSetting();
  const now = useClock("minute");
  if (state.kind === "never") {
    return <>{t("shortcuts.never")}</>;
  }
  const at = formatRecent(state.at, now, time);
  switch (state.kind) {
    case "running":
      return <>{t("shortcuts.running").replace("{at}", at)}</>;
    case "done":
      return <>{t("shortcuts.done").replace("{at}", at)}</>;
    case "exit":
      return <>{t("shortcuts.exit").replace("{code}", String(state.code)).replace("{at}", at)}</>;
    case "failed":
      return <>{t("shortcuts.failed").replace("{error}", state.error).replace("{at}", at)}</>;
  }
};

const TONES: Readonly<Record<RunState["kind"], string>> = Object.freeze({
  never: "",
  running: "running",
  done: "ok",
  exit: "failed",
  failed: "failed",
});

interface CommandProps {
  readonly shortcut: Shortcut;
  readonly client: string;
  readonly connected: boolean;
  readonly state: RunState;
  readonly readError: ErrorSummary | null;
}

const Command = ({ shortcut, client, connected, state, readError }: CommandProps) => {
  const { t } = useWords(SHORTCUT_WORDS);
  const commands = useDeskCommands();
  const [asking, setAsking] = useState(false);
  const [failure, setFailure] = useState<unknown>(null);
  const run = async (): Promise<void> => {
    setAsking(true);
    setFailure(null);
    try {
      await commands.runShortcut({ params: { name: shortcut.name }, query: {}, body: null });
    } catch (error) {
      setFailure(error);
    } finally {
      setAsking(false);
    }
  };
  const output = state.kind === "never" || state.kind === "running" ? "" : state.output;
  return (
    <li className={styles.command} data-tone={TONES[state.kind]} data-shortcut={shortcut.name} data-run-state={state.kind}>
      <div className={styles.line}>
        <button
          type="button"
          disabled={!connected || asking || state.kind === "running"}
          title={`${t("shortcuts.run_tip").replace("{name}", client)} ${shortcut.argv.join(" ")} (${shortcut.project})`}
          onClick={() => void run()}
          data-write="shortcuts.run"
          data-run={shortcut.name}
        >
          {shortcut.name}
        </button>
        <span className={styles.state} data-shortcut-state="">
          <StateText state={state} />
        </span>
      </div>
      {failure === null ? null : (
        <div className={styles.failure}>
          <span>{t("shortcuts.run_failed")}</span>
          <ErrorAlert error={failure} />
        </div>
      )}
      {readError === null ? null : (
        <p role="alert" className={styles.failure} data-code={readError.code}>
          <strong>{readError.code}</strong> {readError.message}
        </p>
      )}
      {output === "" ? null : (
        <details className={styles.output}>
          <summary title={t("shortcuts.expand")} data-last-line="">
            {lastLine(output)}
          </summary>
          <pre data-output="">{output}</pre>
        </details>
      )}
    </li>
  );
};

const RanCommand = ({ session, ...props }: Omit<CommandProps, "state" | "readError"> & { readonly session: Session }) => {
  const { state } = useTranscript(session.id);
  return <Command {...props} state={runState(session, state.blocks)} readError={state.error} />;
};

const NEVER: RunState = Object.freeze({ kind: "never" });

export const ShortcutsPanel = () => {
  const { t } = useWords(SHORTCUT_WORDS);
  const list = useRead("ShortcutList", NO_INPUT);
  const projects = useRead("ProjectList", NO_INPUT);
  const clients = useWorld(selectClients);
  const sessions = useWorld(selectSessions);
  if (list.status === "error" || projects.status === "error") {
    return (
      <div className={styles.panel} data-shortcuts-panel="">
        {list.status === "error" ? <ErrorAlert error={list.error} /> : null}
        {projects.status === "error" ? <ErrorAlert error={projects.error} /> : null}
      </div>
    );
  }
  if (list.status === "loading" || projects.status === "loading") {
    return (
      <div className={styles.panel} data-shortcuts-panel="">
        <p className={styles.muted}>{t("shortcuts.reading")}</p>
      </div>
    );
  }
  const groups = shortcutsByMachine(list.data.items, projects.data.items, clients);
  return (
    <div className={styles.panel} data-shortcuts-panel="">
      {groups.length === 0 ? <p className={styles.muted}>{t("shortcuts.none")}</p> : null}
      {groups.map((group) => (
        <section key={group.client} className={styles.host} aria-label={t("shortcuts.host_commands").replace("{name}", group.client)} data-shortcut-host={group.client}>
          <h3 className={styles.hostName}>
            {group.client}
            {group.connected ? null : <span className={styles.offline}>{t("shortcuts.offline")}</span>}
          </h3>
          <ul className={styles.commands}>
            {group.shortcuts.map((shortcut) => {
              const session = latestRun(sessions, shortcut.name);
              return session === null ? (
                <Command key={shortcut.name} shortcut={shortcut} client={group.client} connected={group.connected} state={NEVER} readError={null} />
              ) : (
                <RanCommand key={`${shortcut.name}:${session.id}`} shortcut={shortcut} client={group.client} connected={group.connected} session={session} />
              );
            })}
          </ul>
        </section>
      ))}
    </div>
  );
};
