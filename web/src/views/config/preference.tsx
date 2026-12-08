import { useState } from "react";
import { useWords } from "../../i18n/index.ts";
import { useDeskState } from "../../runtime/react.tsx";
import { useSaveDeskState } from "../../runtime/reads.tsx";
import type { DeskStateHandle, DeskStateValue, JsonValue } from "../../runtime/reads.tsx";
import { ErrorAlert } from "../../ui/ErrorAlert.tsx";
import { ConfirmDialog } from "../../ui/overlays.tsx";
import { useTabOverlayState } from "../../ui/primitives.ts";
import styles from "./config.module.css";
import { CONFIG_WORDS } from "./words.ts";

export type Edit<T> = (base: T) => T;

interface Conflict<T> {
  readonly value: T;
  readonly version: number;
  readonly edit: Edit<T>;
  readonly onSaved: () => void;
}

export interface PreferenceWriter<T extends JsonValue> {
  readonly state: DeskStateValue<T>;
  readonly busy: boolean;
  readonly failure: unknown;
  readonly conflict: Conflict<T> | null;
  readonly conflictOpen: boolean;
  readonly apply: (edit: Edit<T>, onSaved?: () => void) => void;
  readonly resubmit: () => void;
  readonly dismiss: () => void;
}

const nothing = (): void => undefined;

export const usePreference = <T extends JsonValue>(handle: DeskStateHandle<T>, tabId: string): PreferenceWriter<T> => {
  const state = useDeskState(handle);
  const save = useSaveDeskState();
  const [conflict, setConflict] = useState<Conflict<T> | null>(null);
  const [conflictOpen, setConflictOpen] = useTabOverlayState(tabId);
  const [failure, setFailure] = useState<unknown>(null);
  const [busy, setBusy] = useState(false);

  const close = (): void => {
    setConflict(null);
    setConflictOpen(false);
  };

  const submit = async (base: T, version: number, edit: Edit<T>, onSaved: () => void): Promise<void> => {
    setBusy(true);
    setFailure(null);
    try {
      const saved = await save(handle, edit(base), version);
      if (saved.ok) {
        close();
        onSaved();
      } else {
        setConflict({ ...saved.conflict, edit, onSaved });
        setConflictOpen(true);
      }
    } catch (error) {
      close();
      setFailure(error);
    } finally {
      setBusy(false);
    }
  };

  return {
    state,
    busy,
    failure,
    conflict,
    conflictOpen: conflict !== null && conflictOpen,
    apply: (edit, onSaved = nothing) => {
      if (state.status === "ready") {
        void submit(state.value, state.version, edit, onSaved);
      }
    },
    resubmit: () => {
      if (conflict !== null) {
        void submit(conflict.value, conflict.version, conflict.edit, conflict.onSaved);
      }
    },
    dismiss: close,
  };
};

export const readyValue = <T extends JsonValue>(writer: PreferenceWriter<T>): T | null =>
  writer.state.status === "ready" ? writer.state.value : null;

export const PreferenceStatus = <T extends JsonValue>({ writer, name }: { readonly writer: PreferenceWriter<T>; readonly name: string }) => {
  const { t } = useWords(CONFIG_WORDS);
  const conflict = writer.conflict;
  return (
    <>
      {writer.state.status === "error" ? <ErrorAlert error={writer.state.error} /> : null}
      {writer.failure === null ? null : <ErrorAlert error={writer.failure} />}
      <ConfirmDialog
        open={writer.conflictOpen}
        title={t("prefs.conflict_title")}
        message={
          conflict === null ? null : (
            <span className={styles.conflict} data-preference-conflict={name}>
              <span>{t("prefs.conflict_message")}</span>
              <span>{t("prefs.conflict_server")}</span>
              <code data-conflict-server="">{JSON.stringify(conflict.value)}</code>
              <span>{t("prefs.conflict_mine")}</span>
              <code data-conflict-mine="">{JSON.stringify(conflict.edit(conflict.value))}</code>
            </span>
          )
        }
        confirmLabel={t("prefs.resubmit")}
        onConfirm={writer.resubmit}
        onCancel={writer.dismiss}
      />
    </>
  );
};
