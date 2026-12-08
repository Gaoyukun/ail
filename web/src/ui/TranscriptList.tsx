import { useMemo, useState } from "react";
import type { ReactNode } from "react";
import { useI18n } from "../i18n/index.ts";
import { useTranscript } from "../runtime/react.tsx";
import type { ChatBlock, TurnDelta } from "../runtime/react.tsx";
import type { InboxItem } from "../runtime/views.tsx";
import type { ListController } from "./list-controller.ts";
import { FOLD_BYTES, blockBody, estimateRow, transcriptRows } from "./transcript-rows.ts";
import type { BlockBody, FoldedByDefault, PendingTurn, TranscriptRow, TurnEdges } from "./transcript-rows.ts";
import styles from "./transcript.module.css";
import { VirtualList } from "./VirtualList.tsx";

export interface BlockSlot extends TurnEdges {
  readonly previous: ChatBlock | null;
  readonly body: BlockBody;
  readonly large: boolean;
  readonly folded: boolean;
  readonly pending: boolean;
  readonly onToggle: () => void;
}

export interface TranscriptListProps {
  readonly sessionId: string;
  readonly foldedByDefault: FoldedByDefault;
  readonly renderBlock: (block: ChatBlock, slot: BlockSlot) => ReactNode;
  readonly renderDelta: (delta: TurnDelta, edges: TurnEdges) => ReactNode;
  readonly renderQueued?: (item: InboxItem) => ReactNode;
  readonly openTurns?: readonly PendingTurn[];
  readonly inbox?: readonly InboxItem[];
  readonly controller?: ListController;
  readonly foot?: ReactNode;
  readonly latestLabel?: string;
  readonly paddingStart?: number;
  readonly paddingEnd?: number;
  readonly tail?: ReactNode;
}

const TAIL_KEY = "tail";
const TAIL_ROW_PX = 96;

interface BlockRowProps {
  readonly row: Extract<TranscriptRow, { readonly kind: "block" }>;
  readonly toggled: boolean;
  readonly foldedByDefault: FoldedByDefault;
  readonly onToggle: (key: string) => void;
  readonly renderBlock: TranscriptListProps["renderBlock"];
}

const BlockRow = ({ row, toggled, foldedByDefault, onToggle, renderBlock }: BlockRowProps) => {
  const { block } = row;
  const body = useMemo(() => blockBody(block), [block]);
  const large = body.bytes > FOLD_BYTES;
  const folded = (large || foldedByDefault(block)) !== toggled;
  return renderBlock(block, {
    previous: row.previous,
    body,
    large,
    folded,
    pending: row.pending,
    turnEnd: row.turnEnd,
    onToggle: () => onToggle(row.key),
  });
};

const rowAt = (rows: readonly TranscriptRow[], index: number): TranscriptRow => {
  const row = rows[index];
  if (row === undefined) {
    throw new RangeError(`the transcript has ${rows.length} rows, asked for row ${index}`);
  }
  return row;
};

const TranscriptBody = ({
  sessionId,
  foldedByDefault,
  renderBlock,
  renderDelta,
  renderQueued,
  openTurns,
  inbox,
  controller,
  foot,
  latestLabel,
  paddingStart,
  paddingEnd,
  tail,
}: TranscriptListProps) => {
  const { t } = useI18n();
  const { handle, state } = useTranscript(sessionId);
  const [toggled, setToggled] = useState<ReadonlySet<string>>(() => new Set());
  const ready = state.status === "ready";
  const rows = useMemo(
    () => transcriptRows(state.blocks, state.deltas, ready ? openTurns : undefined, ready && renderQueued !== undefined ? inbox : undefined),
    [state.blocks, state.deltas, ready, openTurns, inbox, renderQueued],
  );
  const toggle = (key: string): void => {
    setToggled((previous) => {
      const next = new Set(previous);
      if (!next.delete(key)) {
        next.add(key);
      }
      return next;
    });
  };
  const loading = state.status === "loading";
  return (
    <section className={styles.transcript} data-session-id={sessionId} data-status={state.status}>
      {state.status === "gap" ? (
        <div role="alert" className={styles.alert}>
          <span>{t("transcript.gap")}</span>
          <button type="button" onClick={handle.reload}>
            {t("transcript.reload")}
          </button>
        </div>
      ) : null}
      {state.status === "error" && state.error !== null ? (
        <div role="alert" className={styles.alert} data-code={state.error.code}>
          <strong className={styles.code}>{state.error.code}</strong>
          <span>{state.error.message}</span>
          <button type="button" onClick={handle.reload}>
            {t("transcript.reload")}
          </button>
        </div>
      ) : null}
      {state.olderError === null ? null : (
        <div role="alert" className={styles.alert} data-code={state.olderError.code}>
          <strong className={styles.code}>{state.olderError.code}</strong>
          <span>{state.olderError.message}</span>
          <button type="button" onClick={handle.loadOlder}>
            {t("transcript.retry")}
          </button>
        </div>
      )}
      {loading || state.hasOlder ? (
        <div className={styles.top}>
          {loading ? (
            <span>{t("transcript.loading")}</span>
          ) : (
            <button type="button" className={styles.older} disabled={state.olderLoading} onClick={handle.loadOlder} data-load-older="">
              {state.olderLoading ? t("transcript.loading_older") : t("transcript.load_older")}
            </button>
          )}
        </div>
      ) : null}
      <VirtualList
        label={t("transcript.label")}
        count={rows.length + (tail === undefined ? 0 : 1)}
        rowKey={(index) => (index === rows.length ? TAIL_KEY : rowAt(rows, index).key)}
        estimateSize={(index) => (index === rows.length ? TAIL_ROW_PX : estimateRow(rowAt(rows, index), toggled, foldedByDefault))}
        onNearStart={handle.loadOlder}
        {...(controller === undefined ? {} : { controller })}
        {...(foot === undefined ? {} : { foot })}
        {...(latestLabel === undefined ? {} : { latestLabel })}
        {...(paddingStart === undefined ? {} : { paddingStart })}
        {...(paddingEnd === undefined ? {} : { paddingEnd })}
        renderRow={(index) => {
          if (index === rows.length) {
            return tail;
          }
          const row = rowAt(rows, index);
          if (row.kind === "delta") {
            return renderDelta(row.delta, { turnEnd: row.turnEnd });
          }
          if (row.kind === "queued") {
            return renderQueued === undefined ? null : renderQueued(row.item);
          }
          return (
            <BlockRow
              row={row}
              toggled={toggled.has(row.key)}
              foldedByDefault={foldedByDefault}
              onToggle={toggle}
              renderBlock={renderBlock}
            />
          );
        }}
      />
    </section>
  );
};

export const TranscriptList = (props: TranscriptListProps) => <TranscriptBody key={props.sessionId} {...props} />;
