import { useState } from "react";
import { useWords } from "../../i18n/index.ts";
import { useDeskCommands } from "../../runtime/react.tsx";
import { BINDING_SCOPES, PERMISSIONS, useRead } from "../../runtime/reads.tsx";
import type { ReadState } from "../../runtime/reads.tsx";
import { ErrorAlert } from "../../ui/ErrorAlert.tsx";
import {
  BINDING_COLUMNS,
  CAPACITY_COLUMNS,
  EMPTY_BINDING,
  EMPTY_CAPACITY,
  EMPTY_ENVELOPE,
  ENVELOPE_COLUMNS,
  bindingCells,
  bindingsBody,
  capacityBody,
  capacityCells,
  envelopeCells,
  envelopesBody,
} from "./cfg.ts";
import type { Cells } from "./cfg.ts";
import styles from "./config.module.css";
import { Block, SaveBar } from "./parts.tsx";
import { CONFIG_WORDS } from "./words.ts";
import type { ConfigWord } from "./words.ts";

type TableId = "harness-bindings" | "resource-capacity" | "plugin-envelopes";

interface Row<K extends string> {
  readonly id: string;
  readonly cells: Cells<K>;
}

interface TableProps<K extends string> {
  readonly table: TableId;
  readonly columns: readonly K[];
  readonly labels: Readonly<Record<K, ConfigWord>>;
  readonly options?: Partial<Readonly<Record<K, readonly string[]>>>;
  readonly read: ReadState<readonly Cells<K>[]>;
  readonly empty: Cells<K>;
  readonly save: (rows: readonly Cells<K>[]) => Promise<unknown>;
  readonly hint?: string;
}

const savedRows = <K extends string>(read: ReadState<readonly Cells<K>[]>): readonly Row<K>[] =>
  read.status === "ready" ? read.data.map((cells, index) => ({ id: `saved:${index}`, cells })) : [];

const CfgTable = <K extends string>({ table, columns, labels, options, read, empty, save, hint }: TableProps<K>) => {
  const { t } = useWords(CONFIG_WORDS);
  const [draft, setDraft] = useState<readonly Row<K>[] | null>(null);
  const [added, setAdded] = useState(0);
  const [failure, setFailure] = useState<unknown>(null);
  const [busy, setBusy] = useState(false);
  const saved = savedRows(read);
  const rows = draft ?? saved;
  const change = (id: string, column: K, value: string): void =>
    setDraft((current) => (current ?? saved).map((row) => (row.id === id ? { ...row, cells: { ...row.cells, [column]: value } } : row)));
  const submit = async (): Promise<void> => {
    setBusy(true);
    setFailure(null);
    try {
      await save(rows.map((row) => row.cells));
      setDraft(null);
    } catch (error) {
      setFailure(error);
    } finally {
      setBusy(false);
    }
  };
  return (
    <form
      className={styles.cfgTable}
      data-cfg-table={table}
      data-write={`cfg.${table}`}
      onSubmit={(event) => {
        event.preventDefault();
        if (draft !== null && !busy) {
          void submit();
        }
      }}
    >
      <h4 className={styles.groupTitle}>
        {t(`cfg.table.${table}`)} <code className={styles.id}>{table}</code>
      </h4>
      {read.status === "loading" ? <p className={styles.empty}>{t("config.loading")}</p> : null}
      {read.status === "error" ? <ErrorAlert error={read.error} /> : null}
      <div className={styles.scroll}>
        <table className={styles.table}>
          <thead>
            <tr>
              {columns.map((column) => (
                <th key={column}>{t(labels[column])}</th>
              ))}
              <th />
            </tr>
          </thead>
          <tbody>
            {rows.map((row) => (
              <tr key={row.id} data-cfg-row="">
                {columns.map((column) => {
                  const choices = options?.[column];
                  return (
                    <td key={column}>
                      {choices === undefined ? (
                        <input
                          className={styles.cell}
                          value={row.cells[column]}
                          aria-label={t(labels[column])}
                          onChange={(event) => change(row.id, column, event.target.value)}
                          data-column={column}
                        />
                      ) : (
                        <select
                          value={row.cells[column]}
                          aria-label={t(labels[column])}
                          onChange={(event) => change(row.id, column, event.target.value)}
                          data-column={column}
                        >
                          {choices.map((choice) => (
                            <option key={choice} value={choice}>
                              {choice}
                            </option>
                          ))}
                        </select>
                      )}
                    </td>
                  );
                })}
                <td>
                  <button type="button" onClick={() => setDraft(rows.filter((item) => item.id !== row.id))} data-remove-row="">
                    {t("table.remove")}
                  </button>
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>
      {read.status === "ready" && rows.length === 0 ? <p className={styles.empty}>{t("cfg.empty")}</p> : null}
      {hint === undefined ? null : <p className={styles.note}>{hint}</p>}
      <div className={styles.actions}>
        <button
          type="button"
          disabled={read.status !== "ready"}
          onClick={() => {
            setDraft([...rows, { id: `added:${added}`, cells: empty }]);
            setAdded(added + 1);
          }}
          data-add-row=""
        >
          {t("table.add")}
        </button>
      </div>
      <SaveBar dirty={draft !== null} busy={busy}>
        <button type="submit" data-variant="primary" disabled={draft === null || busy} data-save="">
          {busy ? t("table.saving") : t("table.save")}
        </button>
        <button type="button" disabled={draft === null || busy} onClick={() => setDraft(null)} data-discard="">
          {t("config.undo")}
        </button>
        {failure === null ? null : <ErrorAlert error={failure} />}
      </SaveBar>
    </form>
  );
};

const mapRead = <T, U>(read: ReadState<{ readonly items: readonly T[] }>, map: (item: T) => U): ReadState<readonly U[]> =>
  read.status === "ready" ? { status: "ready", data: read.data.items.map(map) } : read;

const BINDING_LABELS = Object.freeze({
  scope: "cfg.scope",
  key: "cfg.key",
  harness: "cfg.harness",
  model: "cfg.model",
  thinking: "cfg.thinking",
  client_name: "cfg.client_name",
} as const);

const CAPACITY_LABELS = Object.freeze({ resource: "cfg.resource", client_name: "cfg.client_name", capacity: "cfg.capacity" } as const);

const ENVELOPE_LABELS = Object.freeze({ project: "cfg.project", permissions: "cfg.permissions" } as const);

const NO_INPUT = Object.freeze({ params: {}, query: {}, body: null });

const HarnessBindingsTable = () => {
  const commands = useDeskCommands();
  const read = useRead("HarnessBindings", NO_INPUT);
  return (
    <CfgTable
      table="harness-bindings"
      columns={BINDING_COLUMNS}
      labels={BINDING_LABELS}
      options={{ scope: BINDING_SCOPES }}
      read={mapRead(read, bindingCells)}
      empty={EMPTY_BINDING}
      save={(rows) => commands.saveHarnessBindings({ params: {}, query: {}, body: bindingsBody(rows) })}
    />
  );
};

const ResourceCapacityTable = () => {
  const { t } = useWords(CONFIG_WORDS);
  const commands = useDeskCommands();
  const read = useRead("ResourceCapacity", NO_INPUT);
  return (
    <CfgTable
      table="resource-capacity"
      columns={CAPACITY_COLUMNS}
      labels={CAPACITY_LABELS}
      read={mapRead(read, capacityCells)}
      empty={EMPTY_CAPACITY}
      save={(rows) => commands.saveResourceCapacity({ params: {}, query: {}, body: capacityBody(rows) })}
      hint={`${t("cfg.resources_hint")}: core:harness:<harness> core:terminal-pty plugin:<plugin>:<resource>`}
    />
  );
};

const PluginEnvelopesTable = () => {
  const { t } = useWords(CONFIG_WORDS);
  const commands = useDeskCommands();
  const read = useRead("PluginEnvelopes", NO_INPUT);
  return (
    <CfgTable
      table="plugin-envelopes"
      columns={ENVELOPE_COLUMNS}
      labels={ENVELOPE_LABELS}
      read={mapRead(read, envelopeCells)}
      empty={EMPTY_ENVELOPE}
      save={(rows) => commands.savePluginEnvelopes({ params: {}, query: {}, body: envelopesBody(rows) })}
      hint={`${t("cfg.permissions_hint")}: ${PERMISSIONS.join(" ")}`}
    />
  );
};

export const CfgSection = () => (
  <Block id="cfg">
    <HarnessBindingsTable />
    <ResourceCapacityTable />
    <PluginEnvelopesTable />
  </Block>
);
