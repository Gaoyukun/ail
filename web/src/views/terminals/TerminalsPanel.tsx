import { useWorld } from "@ail/ui-sdk";
import type { WorldSnapshot } from "@ail/ui-sdk";
import { useState } from "react";
import { useWords } from "../../i18n/index.ts";
import { useClassState, useDeskCommands, useTimeSetting } from "../../runtime/react.tsx";
import { useRead } from "../../runtime/reads.tsx";
import { useRememberFolder } from "../../runtime/views.tsx";
import type { Client, Terminal } from "../../runtime/views.tsx";
import type { ScopeProps } from "../../ui/contributions.ts";
import { ControlOnly } from "../../ui/ControlOnly.tsx";
import { ErrorAlert } from "../../ui/ErrorAlert.tsx";
import { ConfirmDialog } from "../../ui/overlays.tsx";
import { MachineFolderPicker } from "../../ui/picker.tsx";
import type { PickedPlace } from "../../ui/picker.tsx";
import { useNavigation, useTabOverlayState } from "../../ui/primitives.ts";
import { formatShort } from "../../ui/RelativeTime.tsx";
import { ptyClients, shellName, shellsFor, terminalCreateBody, terminalsByMachine } from "./derive.ts";
import styles from "./terminals.module.css";
import { TERMINAL_WORDS } from "./words.ts";

const NO_INPUT = Object.freeze({ params: {}, query: {}, body: null });

const selectClients = (world: WorldSnapshot): readonly Client[] => world.clients;

const Shells = ({ picked, client }: { readonly picked: PickedPlace | null; readonly client: Client }) => {
  const { t } = useWords(TERMINAL_WORDS);
  const commands = useDeskCommands();
  const navigate = useNavigation();
  const remember = useRememberFolder();
  const [opening, setOpening] = useState<string | null>(null);
  const [failure, setFailure] = useState<unknown>(null);
  const folder = picked?.kind === "folder" ? picked.path : null;
  const open = async (shell: string, cwd: string): Promise<void> => {
    setOpening(shell);
    setFailure(null);
    try {
      const created = await commands.createTerminal({ params: {}, query: {}, body: terminalCreateBody(client.name, shell, cwd) });
      remember(client.name, cwd);
      navigate({ view: "terminal", terminal_id: created.id });
    } catch (error) {
      setFailure(error);
    } finally {
      setOpening(null);
    }
  };
  return (
    <section className={styles.step} aria-label={t("terminals.choose_shell")}>
      <h3 className={styles.stepTitle}>
        {t("terminals.choose_shell")}
        <span className={styles.stepAside}>
          {folder === null ? (
            t("terminals.folder_first")
          ) : (
            <>
              {t("terminals.in")} <code>{folder}</code>
            </>
          )}
        </span>
      </h3>
      <div className={styles.shells} data-write="terminal.create">
        {shellsFor(client).map((shell) => (
          <button
            key={shell}
            type="button"
            disabled={folder === null || opening !== null}
            onClick={() => {
              if (folder !== null) {
                void open(shell, folder);
              }
            }}
            data-shell={shell}
          >
            {opening === shell ? `${t("terminals.opening")} ${shellName(shell)}` : shellName(shell)}
          </button>
        ))}
      </div>
      {failure === null ? null : <ErrorAlert error={failure} />}
    </section>
  );
};

const NewTerminal = () => {
  const { t } = useWords(TERMINAL_WORDS);
  const clients = ptyClients(useWorld(selectClients));
  return (
    <section className={styles.part} aria-label={t("terminals.new")} data-new-terminal="">
      <h3 className={styles.partTitle}>{t("terminals.new")}</h3>
      <MachineFolderPicker clients={clients}>
        {(picked, client) => (client === null ? null : <Shells key={client.name} picked={picked} client={client} />)}
      </MachineFolderPicker>
    </section>
  );
};

interface RowProps {
  readonly terminal: Terminal;
  readonly shown: boolean;
  readonly onAttach: (terminal: Terminal) => void;
}

const EndTerminal = ({ terminal }: { readonly terminal: Terminal }) => {
  const { t } = useWords(TERMINAL_WORDS);
  const commands = useDeskCommands();
  const [busy, setBusy] = useState(false);
  const [failure, setFailure] = useState<unknown>(null);
  const end = async (): Promise<void> => {
    setBusy(true);
    setFailure(null);
    try {
      await commands.closeTerminal({ params: { id: terminal.id }, query: {}, body: null });
    } catch (error) {
      setFailure(error);
    } finally {
      setBusy(false);
    }
  };
  return (
    <>
      <button
        type="button"
        className={styles.end}
        disabled={busy}
        title={`${t("terminals.end_tip")}：${terminal.id}`}
        onClick={() => void end()}
        data-write="terminal.close"
        data-close-terminal={terminal.id}
      >
        {t("terminals.end")}
      </button>
      {failure === null ? null : (
        <div className={styles.rowError}>
          <ErrorAlert error={failure} />
        </div>
      )}
    </>
  );
};

const TerminalRow = ({ terminal, shown, onAttach }: RowProps) => {
  const { t } = useWords(TERMINAL_WORDS);
  const time = useTimeSetting();
  return (
    <li className={styles.row} data-shown={shown} aria-current={shown || undefined} data-terminal={terminal.id} data-attached={terminal.attached}>
      <button
        type="button"
        className={styles.attach}
        title={terminal.attached ? `${t("terminals.attach_taken_tip")} ${terminal.id}` : `${t("terminals.attach_tip")} ${terminal.id}`}
        onClick={() => onAttach(terminal)}
        data-open-terminal={terminal.id}
      >
        <span className={styles.line}>
          <span className={styles.shell}>{shellName(terminal.shell)}</span>
          <span className={styles.id}>{terminal.id}</span>
          {shown ? <span className={styles.here}>{t("terminals.shown")}</span> : null}
        </span>
        <code className={styles.cwd}>{terminal.cwd}</code>
        <span className={styles.meta}>
          <span className={styles.page} data-on={terminal.attached}>
            {terminal.attached ? t("terminals.attached") : t("terminals.detached")}
          </span>
          <time dateTime={new Date(terminal.last_activity_at).toISOString()}>
            {t("terminals.last_activity")} {formatShort(terminal.last_activity_at, time)}
          </time>
        </span>
      </button>
      <ControlOnly>
        <EndTerminal terminal={terminal} />
      </ControlOnly>
    </li>
  );
};

const OpenTerminals = ({ tabId }: ScopeProps) => {
  const { t } = useWords(TERMINAL_WORDS);
  const navigate = useNavigation();
  const clients = useWorld(selectClients);
  const list = useRead("TerminalList", NO_INPUT);
  const target = useClassState("bash")?.target ?? null;
  const shownId = target?.view === "terminal" ? target.terminal_id : null;
  const [asking, setAsking] = useState<Terminal | null>(null);
  const [confirmOpen, setConfirmOpen] = useTabOverlayState(tabId);
  const groups = list.status === "ready" ? terminalsByMachine(clients, list.data.items) : [];
  const attach = (terminal: Terminal): void => {
    if (terminal.attached && terminal.id !== shownId) {
      setAsking(terminal);
      setConfirmOpen(true);
      return;
    }
    navigate({ view: "terminal", terminal_id: terminal.id });
  };
  return (
    <section className={styles.part} aria-label={t("terminals.open_title")} data-open-terminals="">
      <h3 className={styles.partTitle}>{t("terminals.open_title")}</h3>
      {list.status === "loading" ? <p className={styles.muted}>{t("terminals.reading_list")}</p> : null}
      {list.status === "error" ? <ErrorAlert error={list.error} /> : null}
      {list.status === "ready" && groups.length === 0 ? <p className={styles.muted}>{t("terminals.no_connected")}</p> : null}
      {groups.map((group) => (
        <section key={group.client} className={styles.machine} aria-label={t("terminals.on").replace("{name}", group.client)} data-machine-terminals={group.client}>
          <h4 className={styles.machineName}>
            {group.client}
            {group.terminals.length === 0 ? null : <span className={styles.count}>{group.terminals.length}</span>}
          </h4>
          {group.terminals.length === 0 ? (
            <p className={styles.muted}>{t("terminals.none")}</p>
          ) : (
            <ul className={styles.rows}>
              {group.terminals.map((terminal) => (
                <TerminalRow key={terminal.id} terminal={terminal} shown={terminal.id === shownId} onAttach={attach} />
              ))}
            </ul>
          )}
        </section>
      ))}
      <ConfirmDialog
        open={asking !== null && confirmOpen}
        title={t("terminals.attach_title")}
        message={asking === null ? null : `${t("terminals.attach_taken")} ${asking.id}`}
        confirmLabel={t("terminals.attach")}
        onConfirm={() => {
          if (asking !== null) {
            navigate({ view: "terminal", terminal_id: asking.id });
          }
          setAsking(null);
          setConfirmOpen(false);
        }}
        onCancel={() => {
          setAsking(null);
          setConfirmOpen(false);
        }}
      />
    </section>
  );
};

export const TerminalsPanel = ({ tabId }: ScopeProps) => (
  <div className={styles.panel} data-terminals-panel="">
    <ControlOnly>
      <NewTerminal />
    </ControlOnly>
    <OpenTerminals tabId={tabId} />
  </div>
);

export const BashEmpty = () => {
  const { t } = useWords(TERMINAL_WORDS);
  return (
    <p className={styles.empty} data-bash-empty="">
      {t("terminals.empty_class")}
    </p>
  );
};
