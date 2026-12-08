import { useState } from "react";
import { useWords } from "../../i18n/index.ts";
import { ModelAliasPreference } from "../../runtime/reads.tsx";
import type { ScopeProps } from "../../ui/contributions.ts";
import { ConfirmDialog } from "../../ui/overlays.tsx";
import { useTabOverlayState } from "../../ui/primitives.ts";
import styles from "./config.module.css";
import { Block, SaveBar } from "./parts.tsx";
import { PreferenceStatus, readyValue, usePreference } from "./preference.tsx";
import { ALIAS_MAX, aliasProblem, aliasRecord, aliasRows, sameAliases } from "./prefs.ts";
import type { AliasRow } from "./prefs.ts";
import { CONFIG_WORDS } from "./words.ts";

const ModelAliases = ({ tabId }: ScopeProps) => {
  const { t } = useWords(CONFIG_WORDS);
  const writer = usePreference(ModelAliasPreference, tabId);
  const [draft, setDraft] = useState<readonly AliasRow[] | null>(null);
  const [added, setAdded] = useState(0);
  const [asking, setAsking] = useTabOverlayState(tabId);
  const saved = readyValue(writer);
  if (saved === null) {
    return (
      <>
        {writer.state.status === "loading" ? <p className={styles.muted}>{t("config.loading")}</p> : null}
        <PreferenceStatus writer={writer} name="model_alias" />
      </>
    );
  }
  const rows = draft ?? aliasRows(saved);
  const problem = draft === null ? null : aliasProblem(draft);
  const defaults = sameAliases(saved, ModelAliasPreference.initial);
  const busy = writer.busy;
  const change = (id: string, patch: Partial<Omit<AliasRow, "id">>): void => setDraft(rows.map((row) => (row.id === id ? { ...row, ...patch } : row)));
  const numbered = (word: "models.id_of" | "models.alias_of" | "models.remove_of", index: number): string => t(word).replace("{row}", String(index + 1));
  return (
    <form
      data-model-aliases=""
      data-write="preference.model_alias"
      onSubmit={(event) => {
        event.preventDefault();
        if (draft !== null && problem === null && !busy) {
          writer.apply(
            () => aliasRecord(draft),
            () => setDraft(null),
          );
        }
      }}
    >
      {defaults ? (
        <p className={styles.muted} data-model-alias-defaults="">
          {t("models.defaults")}
        </p>
      ) : null}
      <div className={styles.scroll}>
        <table className={styles.table} aria-label={t("config.section.models")}>
          <thead>
            <tr>
              <th>{t("models.id")}</th>
              <th>{t("models.alias")}</th>
              <th />
            </tr>
          </thead>
          <tbody>
            {rows.map((row, index) => (
              <tr key={row.id} data-alias-row={row.key}>
                <td>
                  <input
                    value={row.key}
                    aria-label={numbered("models.id_of", index)}
                    autoCapitalize="none"
                    spellCheck={false}
                    disabled={busy}
                    onChange={(event) => change(row.id, { key: event.target.value })}
                    data-field="key"
                  />
                </td>
                <td>
                  <input
                    value={row.alias}
                    maxLength={ALIAS_MAX}
                    aria-label={numbered("models.alias_of", index)}
                    autoCapitalize="none"
                    spellCheck={false}
                    disabled={busy}
                    onChange={(event) => change(row.id, { alias: event.target.value })}
                    data-field="alias"
                  />
                </td>
                <td>
                  <button
                    type="button"
                    disabled={busy}
                    aria-label={numbered("models.remove_of", index)}
                    onClick={() => setDraft(rows.filter((item) => item.id !== row.id))}
                    data-remove-row=""
                  >
                    {t("table.remove")}
                  </button>
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>
      {rows.length === 0 ? <p className={styles.muted}>{t("models.empty")}</p> : null}
      <div className={styles.actions}>
        <button
          type="button"
          disabled={busy}
          onClick={() => {
            setDraft([...rows, { id: `added:${added}`, key: "", alias: "" }]);
            setAdded(added + 1);
          }}
          data-add-row=""
        >
          {t("models.add")}
        </button>
        {defaults ? null : (
          <button type="button" disabled={busy} onClick={() => setAsking(true)} data-reset-defaults="">
            {t("models.reset")}
          </button>
        )}
      </div>
      <ConfirmDialog
        open={asking}
        title={t("models.reset")}
        message={t("models.reset_ask")}
        confirmLabel={t("models.reset")}
        onConfirm={() => {
          setAsking(false);
          writer.apply(
            () => ModelAliasPreference.initial,
            () => setDraft(null),
          );
        }}
        onCancel={() => setAsking(false)}
      />
      <p className={styles.note}>{t("models.hint")}</p>
      <SaveBar dirty={draft !== null} busy={busy}>
        <button type="submit" data-variant="primary" disabled={draft === null || busy || problem !== null} data-save="">
          {busy ? t("table.saving") : t("table.save")}
        </button>
        <button type="button" disabled={draft === null || busy} onClick={() => setDraft(null)} data-undo="">
          {t("config.undo")}
        </button>
        {problem === null ? null : (
          <span className={styles.error} role="alert" data-model-alias-problem={problem}>
            {t(`models.problem.${problem}`)}
          </span>
        )}
      </SaveBar>
      <PreferenceStatus writer={writer} name="model_alias" />
    </form>
  );
};

export const ModelsSection = ({ tabId }: ScopeProps) => (
  <Block id="models">
    <ModelAliases tabId={tabId} />
  </Block>
);
