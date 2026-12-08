import { useCallback, useMemo, useState } from "react";
import type { CSSProperties, ReactNode } from "react";
import { useI18n, useWords } from "../i18n/index.ts";
import { useDeskState, useRevealed, useRuntime, useTranscript } from "../runtime/react.tsx";
import type { ChatBlock, DeltaSegment, TurnDelta } from "../runtime/react.tsx";
import { MessageFoldPreference, useRead } from "../runtime/reads.tsx";
import { useCopy, useFolds } from "../runtime/views.tsx";
import type { Folds, InboxItem, Turn } from "../runtime/views.tsx";
import styles from "./chat.module.css";
import { epochChanged, foldedByDefault, formatSize, kindFolded } from "./chat-blocks.ts";
import { exceedsLines, outlinePrompts, outlineVisible } from "./chat-derive.ts";
import { CHAT_WORDS } from "./chat-words.ts";
import { ErrorAlert } from "./ErrorAlert.tsx";
import type { ListController } from "./list-controller.ts";
import { OutlineRail } from "./OutlineRail.tsx";
import { Dialog } from "./overlays.tsx";
import { mountRef, useClock, useTabOverlayState } from "./primitives.ts";
import { formatElapsed } from "./RelativeTime.tsx";
import { Markdown } from "./rich.tsx";
import { StatusRing } from "./StatusRing.tsx";
import { blockBody, bodyText } from "./transcript-rows.ts";
import type { PendingTurn, TurnEdges } from "./transcript-rows.ts";
import { TranscriptList } from "./TranscriptList.tsx";
import type { BlockSlot } from "./TranscriptList.tsx";

export interface ChatProps {
  readonly sessionId: string;
  readonly tabId: string;
  readonly turns: readonly Turn[];
  readonly inbox?: readonly InboxItem[];
  readonly contextEpoch?: number;
  readonly controller: ListController;
  readonly foot?: ReactNode;
  readonly tail?: ReactNode;
  readonly dock?: ReactNode;
}

const PADDING_START_PX = 14;
const PADDING_END_PX = 24;
const PADDING_END_FOOT_PX = 54;

const FoldBody = ({ lines, children }: { readonly lines: number; readonly children: ReactNode }) => {
  const { t } = useWords(CHAT_WORDS);
  const [long, setLong] = useState(false);
  const [open, setOpen] = useState(false);
  const measure = useCallback(
    (element: HTMLDivElement | null) =>
      mountRef<HTMLDivElement>((box) => {
        const content = box.firstElementChild;
        if (content === null) {
          return undefined;
        }
        const observer = new ResizeObserver(() => {
          setLong(exceedsLines(content.getBoundingClientRect().height, Number.parseFloat(getComputedStyle(box).lineHeight), lines));
        });
        observer.observe(content);
        return () => observer.disconnect();
      })(element),
    [lines],
  );
  return (
    <>
      <div
        ref={measure}
        className={styles.foldable}
        data-folded={long && !open}
        style={{ "--fold-lines": lines } as CSSProperties}
      >
        <div className={styles.foldContent}>{children}</div>
      </div>
      {long ? (
        <button type="button" className={styles.foldToggle} aria-expanded={open} onClick={() => setOpen(!open)} data-line-fold="">
          {open ? t("fold.collapse") : t("fold.expand")}
        </button>
      ) : null}
    </>
  );
};

const Source = ({ block }: { readonly block: ChatBlock }) => {
  const { t } = useI18n();
  return block.origin_kind === null || block.origin_kind === "human" ? null : (
    <div className={styles.source} data-origin={block.origin_kind}>
      {t(`chat.origin.${block.origin_kind}`)}
    </div>
  );
};

const FoldLine = ({ label, summary, open, onToggle, size }: { readonly label: string; readonly summary: string; readonly open: boolean; readonly onToggle: () => void; readonly size: string | null }) => (
  <button type="button" className={styles.foldLine} aria-expanded={open} onClick={onToggle} data-fold="">
    <span className={styles.caret} aria-hidden="true">
      ▸
    </span>
    <span className={styles.foldLabel}>{label}</span>
    <span className={styles.foldSummary}>{summary}</span>
    {size === null ? null : <span className={styles.size}>{size}</span>}
  </button>
);

const NoteLine = ({ block, open, onToggle, size }: { readonly block: ChatBlock; readonly open: boolean; readonly onToggle: () => void; readonly size: string | null }) => {
  const { t } = useI18n();
  return (
    <button type="button" className={styles.noteLine} aria-expanded={open} onClick={onToggle} data-fold="">
      <span className={styles.noteText}>
        {block.kind === "event_envelope" && block.origin_kind !== null ? (
          <span className={styles.noteSource}>{t(`chat.origin.${block.origin_kind}`)}</span>
        ) : null}
        {block.summary}
        {size === null ? null : <span className={styles.size}>{size}</span>}
      </span>
    </button>
  );
};

interface TurnTools {
  readonly sessionId: string;
  readonly turns: ReadonlyMap<string, Turn>;
  readonly replies: ReadonlyMap<string, readonly ChatBlock[]>;
  readonly onRaw: (turnId: string) => void;
  readonly folds: Folds;
  readonly received: number;
  readonly sent: number;
}

const Elapsed = ({ since }: { readonly since: number }) => {
  const now = useClock("second");
  return <span className={styles.elapsed}>{formatElapsed(now - since)}</span>;
};

const CopyReply = ({ blocks }: { readonly blocks: readonly ChatBlock[] }) => {
  const { t } = useWords(CHAT_WORDS);
  const copy = useCopy();
  const [state, setState] = useState<"idle" | "copied" | "failed">("idle");
  const label = state === "copied" ? t("turn.copied") : state === "failed" ? t("turn.copy_failed") : t("turn.copy");
  return (
    <button
      type="button"
      className={styles.footButton}
      data-copy={state}
      onClick={() => {
        copy(blocks.map((block) => blockBody(block).text).join("\n\n")).then(
          () => setState("copied"),
          () => setState("failed"),
        );
      }}
      onPointerLeave={() => setState("idle")}
      onBlur={() => setState("idle")}
      data-copy-reply=""
    >
      {label}
    </button>
  );
};

const TurnFooter = ({ turnId, streaming, tools }: { readonly turnId: string; readonly streaming: boolean; readonly tools: TurnTools }) => {
  const { t } = useWords(CHAT_WORDS);
  const words = useI18n();
  const turn = tools.turns.get(turnId);
  const live = streaming || turn?.ended_at === null;
  const reply = tools.replies.get(turnId);
  return (
    <footer className={styles.footer} data-turn-footer={turnId} data-outcome={live ? "running" : (turn?.outcome ?? "")}>
      {live ? (
        <>
          <StatusRing />
          <span className={styles.working}>{t("turn.working")}</span>
          {turn === undefined ? null : <Elapsed since={turn.started_at} />}
        </>
      ) : null}
      {!live && turn?.outcome !== undefined && turn.outcome !== null ? (
        <span className={styles.outcome} data-outcome={turn.outcome}>
          {t(`turn.${turn.outcome}`)}
        </span>
      ) : null}
      {!live && turn !== undefined && turn.ended_at !== null ? (
        <span className={styles.elapsed}>{formatElapsed(turn.ended_at - turn.started_at)}</span>
      ) : null}
      <span className={styles.footActions}>
        {live || reply === undefined ? null : <CopyReply blocks={reply} />}
        <button type="button" className={styles.footButton} onClick={() => tools.onRaw(turnId)} data-raw={turnId}>
          {words.t("chat.raw")}
        </button>
      </span>
    </footer>
  );
};

const BlockContent = ({ block, slot, tools }: { readonly block: ChatBlock; readonly slot: BlockSlot; readonly tools: TurnTools }) => {
  const { t } = useI18n();
  const message = block.kind === "user_message" || block.kind === "assistant_message";
  const size = slot.large ? formatSize(slot.body.bytes) : null;
  if (!message) {
    return (
      <>
        <NoteLine block={block} open={!slot.folded} onToggle={slot.onToggle} size={size} />
        {slot.folded ? null : <pre className={styles.plain}>{slot.body.text}</pre>}
      </>
    );
  }
  if (slot.large || slot.folded) {
    return (
      <>
        <FoldLine
          label={t(`chat.kind.${block.kind}`)}
          summary={block.origin_kind === null || block.origin_kind === "human" ? block.summary : `${t(`chat.origin.${block.origin_kind}`)} ${block.summary}`}
          open={!slot.folded}
          onToggle={slot.onToggle}
          size={size}
        />
        {slot.folded ? null : <pre className={styles.plain}>{slot.body.text}</pre>}
      </>
    );
  }
  if (block.kind === "user_message") {
    return (
      <div className={styles.message}>
        <Source block={block} />
        <FoldBody lines={tools.received}>
          <div className={styles.markdown}>
            <Markdown text={slot.body.text} />
          </div>
        </FoldBody>
      </div>
    );
  }
  return (
    <div className={styles.reply}>
      <Source block={block} />
      <FoldBody lines={tools.sent}>
        <div className={styles.markdown}>
          <Markdown text={slot.body.text} />
        </div>
      </FoldBody>
    </div>
  );
};

const BlockView = ({ block, slot, tools }: { readonly block: ChatBlock; readonly slot: BlockSlot; readonly tools: TurnTools }) => {
  const { t } = useI18n();
  return (
    <article
      className={styles.row}
      {...(slot.pending ? { "data-pending": "true" } : { "data-seq": block.seq })}
      data-kind={block.kind}
      data-turn={block.turn_id}
      data-folded={slot.folded}
      data-turn-end={slot.turnEnd}
    >
      <div className={styles.inner}>
        {epochChanged(block, slot.previous) ? (
          <div role="separator" className={styles.epoch} data-epoch={block.context_epoch}>
            <span>
              {t("chat.epoch")} {block.context_epoch}
            </span>
          </div>
        ) : null}
        <BlockContent block={block} slot={slot} tools={tools} />
        {slot.turnEnd ? <TurnFooter turnId={block.turn_id} streaming={false} tools={tools} /> : null}
      </div>
    </article>
  );
};

const QueuedView = ({ item, tools }: { readonly item: InboxItem; readonly tools: TurnTools }) => {
  const { t } = useWords(CHAT_WORDS);
  const text = useMemo(() => bodyText(item.body), [item.body]);
  return (
    <article className={styles.row} data-inbox={item.id} data-kind="user_message" data-pending="true" data-turn-end="true">
      <div className={styles.inner}>
        <div className={styles.message}>
          <FoldBody lines={tools.received}>
            <div className={styles.markdown}>
              <Markdown text={text} />
            </div>
          </FoldBody>
        </div>
        <footer className={styles.footer} data-outcome="queued">
          <StatusRing />
          <span className={styles.working}>{t("turn.queued")}</span>
        </footer>
      </div>
    </article>
  );
};

const RevealedText = ({ sessionId, segment }: { readonly sessionId: string; readonly segment: DeltaSegment }) => {
  const shown = useRevealed(sessionId, segment.id, segment.text.length);
  return (
    <div className={styles.reply} data-segment="text">
      <div className={styles.markdown}>
        <Markdown text={segment.text.slice(0, shown)} />
      </div>
    </div>
  );
};

const SegmentFold = ({ segment, folds }: { readonly segment: DeltaSegment; readonly folds: Folds }) => {
  const { t } = useI18n();
  const [open, setOpen] = useState(() => !kindFolded(folds, segment.kind));
  const firstLine = segment.text.trim().split("\n")[0] ?? "";
  return (
    <div data-segment={segment.kind}>
      <FoldLine label={t(`chat.segment.${segment.kind}`)} summary={firstLine} open={open} onToggle={() => setOpen(!open)} size={null} />
      {open ? <pre className={styles.plain}>{segment.text}</pre> : null}
    </div>
  );
};

const DeltaView = ({ delta, edges, tools }: { readonly delta: TurnDelta; readonly edges: TurnEdges; readonly tools: TurnTools }) => (
  <article className={styles.row} data-delta={delta.turn_id} data-turn-end={edges.turnEnd} aria-busy="true">
    <div className={styles.inner}>
      {delta.segments.map((segment) =>
        segment.kind === "text" ? (
          <RevealedText key={segment.id} sessionId={tools.sessionId} segment={segment} />
        ) : (
          <SegmentFold key={segment.id} segment={segment} folds={tools.folds} />
        ),
      )}
      <TurnFooter turnId={delta.turn_id} streaming tools={tools} />
    </div>
  </article>
);

const RawTurn = ({ sessionId, turnId }: { readonly sessionId: string; readonly turnId: string }) => {
  const { t } = useI18n();
  const raw = useRead("TurnRaw", { params: { id: sessionId, turn: turnId }, query: {}, body: null });
  if (raw.status === "loading") {
    return <p className={styles.muted}>{t("chat.loading")}</p>;
  }
  if (raw.status === "error") {
    return <ErrorAlert error={raw.error} />;
  }
  return (
    <div className={styles.rawBody} data-raw-turn={turnId}>
      <p className={styles.muted}>
        {formatSize(raw.data.bytes)}
        {raw.data.truncated ? ` · ${t("chat.raw_truncated")}` : ""}
      </p>
      <pre className={styles.plain}>{raw.data.raw}</pre>
    </div>
  );
};

const repliesOf = (blocks: readonly ChatBlock[]): ReadonlyMap<string, readonly ChatBlock[]> => {
  const replies = new Map<string, ChatBlock[]>();
  for (const block of blocks) {
    if (block.kind === "assistant_message") {
      replies.set(block.turn_id, [...(replies.get(block.turn_id) ?? []), block]);
    }
  }
  return replies;
};

const ChatBody = ({ sessionId, tabId, turns, inbox, contextEpoch, controller, foot, tail, dock }: ChatProps) => {
  const { t } = useI18n();
  const words = useWords(CHAT_WORDS);
  const folds = useFolds();
  const fold = useDeskState(MessageFoldPreference);
  const lines = fold.status === "ready" ? fold.value : MessageFoldPreference.initial;
  const { state } = useTranscript(sessionId);
  const prompts = useMemo(() => outlinePrompts(state.blocks), [state.blocks]);
  const replies = useMemo(() => repliesOf(state.blocks), [state.blocks]);
  const turnMap = useMemo(() => new Map(turns.map((turn) => [turn.id, turn])), [turns]);
  const openTurns = useMemo<readonly PendingTurn[]>(
    () =>
      turns
        .filter((turn) => turn.ended_at === null && turn.input_blocks.length > 0)
        .map((turn) => ({
          id: turn.id,
          context_epoch: contextEpoch ?? 0,
          started_at: turn.started_at,
          input_blocks: turn.input_blocks,
        })),
    [turns, contextEpoch],
  );
  const [width, setWidth] = useState(0);
  const [rawTurn, setRawTurn] = useState<string | null>(null);
  const [rawOpen, setRawOpen] = useTabOverlayState(tabId);
  const stageRef = useCallback(
    (element: HTMLDivElement | null) =>
      mountRef<HTMLDivElement>((stage) => {
        const observer = new ResizeObserver(() => setWidth(stage.clientWidth));
        observer.observe(stage);
        return () => observer.disconnect();
      })(element),
    [],
  );
  const tools: TurnTools = {
    sessionId,
    turns: turnMap,
    replies,
    folds,
    received: lines.received,
    sent: lines.sent,
    onRaw: (turnId) => {
      setRawTurn(turnId);
      setRawOpen(true);
    },
  };
  const rail = outlineVisible(width, prompts);
  return (
    <div className={styles.chat} data-chat={sessionId}>
      <div ref={stageRef} className={styles.stage} data-outline={rail}>
        <TranscriptList
          sessionId={sessionId}
          foldedByDefault={foldedByDefault(folds)}
          openTurns={openTurns}
          {...(inbox === undefined ? {} : { inbox })}
          controller={controller}
          latestLabel={words.t("flow.latest")}
          paddingStart={PADDING_START_PX}
          paddingEnd={foot === undefined ? PADDING_END_PX : PADDING_END_FOOT_PX}
          {...(foot === undefined ? {} : { foot })}
          {...(tail === undefined ? {} : { tail })}
          renderBlock={(block, slot) => <BlockView block={block} slot={slot} tools={tools} />}
          renderDelta={(delta, edges) => <DeltaView delta={delta} edges={edges} tools={tools} />}
          renderQueued={(item) => <QueuedView item={item} tools={tools} />}
        />
        {rail ? <OutlineRail prompts={prompts} controller={controller} /> : null}
      </div>
      {dock}
      <Dialog open={rawOpen && rawTurn !== null} onOpenChange={setRawOpen} title={t("chat.raw_title")} description={rawTurn ?? ""}>
        {rawTurn === null ? null : <RawTurn sessionId={sessionId} turnId={rawTurn} />}
      </Dialog>
    </div>
  );
};

export const Chat = (props: ChatProps) => <ChatBody key={props.sessionId} {...props} />;

const nextFrame = (frame: (callback: () => void) => () => void): Promise<void> =>
  new Promise((resolve) => {
    frame(resolve);
  });

export const useSeekTurn = (sessionId: string, controller: ListController): ((turnId: string) => Promise<boolean>) => {
  const runtime = useRuntime();
  return async (turnId) => {
    const handle = runtime.openTranscript(sessionId);
    for (;;) {
      const state = handle.store.getState();
      const index = state.blocks.findIndex((block) => block.turn_id === turnId);
      if (index >= 0) {
        await nextFrame(runtime.frame);
        controller.scrollToIndex(index);
        return true;
      }
      if (!state.hasOlder || state.olderError !== null) {
        return false;
      }
      const before = state.firstSeq;
      await new Promise<void>((resolve) => {
        const off = handle.store.subscribe(() => {
          if (!handle.store.getState().olderLoading) {
            off();
            resolve();
          }
        });
        handle.loadOlder();
        if (!handle.store.getState().olderLoading) {
          off();
          resolve();
        }
      });
      if (handle.store.getState().firstSeq === before) {
        return false;
      }
    }
  };
};
