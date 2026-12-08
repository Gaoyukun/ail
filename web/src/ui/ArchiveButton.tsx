import { useMemo, useState } from "react";
import { defineWords, useWords } from "../i18n/index.ts";
import { useDeskState } from "../runtime/react.tsx";
import { ArchivedGoalsPreference, useSaveDeskState } from "../runtime/reads.tsx";
import { ErrorAlert } from "./ErrorAlert.tsx";
import { ConfirmDialog } from "./overlays.tsx";

const ARCHIVE_WORDS = defineWords(
  {
    "archive.action": "归档",
    "archive.undo": "取消归档",
    "archive.conflict_title": "归档列表已在别处修改",
    "archive.conflict_message": "服务端当前的归档列表如下；确认后在它的基础上重新提交这次修改。",
    "archive.conflict_empty": "（空）",
    "archive.resubmit": "重新提交",
  },
  {
    "archive.action": "Archive",
    "archive.undo": "Unarchive",
    "archive.conflict_title": "The archived list changed elsewhere",
    "archive.conflict_message": "This is the archived list on the server now; confirm to apply this change on top of it.",
    "archive.conflict_empty": "(empty)",
    "archive.resubmit": "Resubmit",
  },
);

export const withArchived = (current: readonly string[], goalId: string, archive: boolean): string[] => {
  const rest = current.filter((id) => id !== goalId);
  return archive ? [...rest, goalId] : rest;
};

export const useArchivedIds = (): ReadonlySet<string> => {
  const state = useDeskState(ArchivedGoalsPreference);
  return useMemo(() => new Set(state.status === "ready" ? state.value : []), [state]);
};

interface Conflict {
  readonly value: readonly string[];
  readonly version: number;
}

export interface ArchiveButtonProps {
  readonly goalId: string;
  readonly archived: boolean;
  readonly className?: string;
  readonly onError?: (error: unknown) => void;
}

export const ArchiveButton = ({ goalId, archived, className, onError }: ArchiveButtonProps) => {
  const { t } = useWords(ARCHIVE_WORDS);
  const state = useDeskState(ArchivedGoalsPreference);
  const save = useSaveDeskState();
  const [conflict, setConflict] = useState<Conflict | null>(null);
  const [failure, setFailure] = useState<unknown>(null);
  const [busy, setBusy] = useState(false);
  const archive = !archived;

  const reportError = (error: unknown): void => {
    if (onError !== undefined) {
      onError(error);
    } else {
      setFailure(error);
    }
  };

  const submit = async (base: readonly string[], version: number): Promise<void> => {
    if (busy) {
      return;
    }
    setConflict(null);
    setBusy(true);
    reportError(null);
    try {
      const saved = await save(ArchivedGoalsPreference, withArchived(base, goalId, archive), version);
      setConflict(saved.ok ? null : saved.conflict);
    } catch (error) {
      setConflict(null);
      reportError(error);
    } finally {
      setBusy(false);
    }
  };

  return (
    <>
      <button
        type="button"
        {...(className === undefined ? {} : { className })}
        data-write={archive ? "board.archive" : "board.unarchive"}
        disabled={busy || state.status !== "ready"}
        onClick={() => {
          if (state.status === "ready") {
            void submit(state.value, state.version);
          }
        }}
      >
        {t(archive ? "archive.action" : "archive.undo")}
      </button>
      {onError === undefined && failure !== null ? <ErrorAlert error={failure} /> : null}
      <ConfirmDialog
        open={conflict !== null}
        title={t("archive.conflict_title")}
        message={
          <>
            {t("archive.conflict_message")}{" "}
            <code data-archive-conflict="">{conflict === null || conflict.value.length === 0 ? t("archive.conflict_empty") : conflict.value.join(", ")}</code>
          </>
        }
        confirmLabel={t("archive.resubmit")}
        onConfirm={() => {
          if (conflict !== null) {
            void submit(conflict.value, conflict.version);
          }
        }}
        onCancel={() => setConflict(null)}
      />
    </>
  );
};
