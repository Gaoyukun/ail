import type { ChatBlock, TurnDelta } from "../runtime/react.tsx";
import type { InboxItem, TurnInputBlock } from "../runtime/views.tsx";

export const FOLD_BYTES = 20 * 1024;

export interface TurnEdges {
  readonly turnEnd: boolean;
}

export interface PendingTurn {
  readonly id: string;
  readonly context_epoch: number;
  readonly started_at: number;
  readonly input_blocks: readonly TurnInputBlock[];
}

export type TranscriptRow =
  | ({ readonly kind: "block"; readonly key: string; readonly block: ChatBlock; readonly previous: ChatBlock | null; readonly pending: boolean } & TurnEdges)
  | ({ readonly kind: "delta"; readonly key: string; readonly delta: TurnDelta } & TurnEdges)
  | ({ readonly kind: "queued"; readonly key: string; readonly item: InboxItem } & TurnEdges);

export interface BlockBody {
  readonly text: string;
  readonly bytes: number;
}

export const bodyText = (content: unknown): string => {
  if (typeof content === "string") {
    return content;
  }
  if (content !== null && typeof content === "object" && "text" in content && typeof content.text === "string") {
    return content.text;
  }
  return JSON.stringify(content, null, 2);
};

export const blockBody = (block: ChatBlock): BlockBody => {
  const text = bodyText(block.content);
  return { text, bytes: new TextEncoder().encode(text).length };
};

export const rowTurn = (row: TranscriptRow): string | null =>
  row.kind === "queued" ? null : row.kind === "block" ? row.block.turn_id : row.delta.turn_id;

const isMessage = (block: ChatBlock): boolean => block.kind === "user_message" || block.kind === "assistant_message";

const turnRuns = (blocks: readonly ChatBlock[]): readonly (readonly ChatBlock[])[] =>
  blocks.reduce<ChatBlock[][]>((runs, block) => {
    const last = runs.at(-1);
    if (last !== undefined && last[0]?.turn_id === block.turn_id) {
      last.push(block);
    } else {
      runs.push([block]);
    }
    return runs;
  }, []);

const askedFirst = (run: readonly ChatBlock[]): readonly ChatBlock[] => {
  const asked = run.findIndex((block) => block.kind === "user_message");
  if (asked <= 0 || run.slice(0, asked).some(isMessage)) {
    return run;
  }
  const after = run.findIndex((block, index) => index > asked && block.kind !== "user_message");
  const end = after === -1 ? run.length : after;
  return [...run.slice(asked, end), ...run.slice(0, asked), ...run.slice(end)];
};

const readingOrder = (blocks: readonly ChatBlock[]): readonly ChatBlock[] => turnRuns(blocks).flatMap(askedFirst);

type TurnItem =
  | { readonly kind: "block"; readonly key: string; readonly block: ChatBlock; readonly previous: ChatBlock | null; readonly pending: boolean }
  | { readonly kind: "delta"; readonly key: string; readonly delta: TurnDelta };

const itemTurn = (item: TurnItem): string => (item.kind === "block" ? item.block.turn_id : item.delta.turn_id);

const syntheticBlocks = (turn: PendingTurn): readonly ChatBlock[] =>
  askedFirst(
    turn.input_blocks.map((input, index): ChatBlock => ({
      seq: -(index + 1),
      turn_id: turn.id,
      context_epoch: turn.context_epoch,
      kind: input.kind,
      origin_kind: input.origin_kind,
      summary: input.summary,
      content: input.content,
      at: turn.started_at,
    })),
  );

export const transcriptRows = (
  blocks: readonly ChatBlock[],
  deltas: readonly TurnDelta[],
  openTurns: readonly PendingTurn[] = [],
  inbox: readonly InboxItem[] = [],
): readonly TranscriptRow[] => {
  const ordered = readingOrder(blocks);
  const committedTurns = new Set(ordered.map((block) => block.turn_id));
  const deltaByTurn = new Map(deltas.map((delta) => [delta.turn_id, delta]));
  const usedDeltas = new Set<string>();
  const items: TurnItem[] = [];
  let previous: ChatBlock | null = null;
  for (const block of ordered) {
    items.push({ kind: "block", key: `block:${block.seq}`, block, previous, pending: false });
    previous = block;
  }
  for (const turn of openTurns) {
    if (committedTurns.has(turn.id)) {
      continue;
    }
    syntheticBlocks(turn).forEach((block, index) => {
      items.push({ kind: "block", key: `pending:${turn.id}:${index}`, block, previous, pending: true });
      previous = block;
    });
    const matching = deltaByTurn.get(turn.id);
    if (matching !== undefined) {
      usedDeltas.add(turn.id);
      items.push({ kind: "delta", key: `delta:${matching.turn_id}`, delta: matching });
    }
  }
  for (const delta of deltas) {
    if (!usedDeltas.has(delta.turn_id)) {
      items.push({ kind: "delta", key: `delta:${delta.turn_id}`, delta });
    }
  }
  const turnRows: TranscriptRow[] = items.map((item, index) => {
    const next = items[index + 1];
    const turnEnd = next === undefined || itemTurn(next) !== itemTurn(item);
    return { ...item, turnEnd };
  });
  const queuedRows: TranscriptRow[] = inbox
    .filter((item) => item.kind === "user_message")
    .map((item) => ({ kind: "queued", key: `inbox:${item.id}`, item, turnEnd: true }));
  return [...turnRows, ...queuedRows];
};

const linesFor = (chars: number): number => Math.ceil(chars / 90);

const roughChars = (content: unknown): number => {
  if (typeof content === "string") {
    return content.length;
  }
  if (content !== null && typeof content === "object" && "text" in content && typeof content.text === "string") {
    return content.text.length;
  }
  return 180;
};

export const FOLDED_ROW_PX = 64;

export type FoldedByDefault = (block: ChatBlock) => boolean;

export const estimateRow = (row: TranscriptRow, toggled: ReadonlySet<string>, foldedByDefault: FoldedByDefault): number => {
  if (row.kind === "delta") {
    const chars = row.delta.segments.reduce((sum, segment) => sum + segment.text.length, 0);
    return Math.min(800, 64 + linesFor(chars) * 20);
  }
  if (row.kind === "queued") {
    const chars = roughChars(row.item.body);
    return Math.min(4_000, 64 + linesFor(chars) * 20);
  }
  const chars = roughChars(row.block.content);
  const folded = (chars > FOLD_BYTES || foldedByDefault(row.block)) !== toggled.has(row.key);
  if (folded) {
    return FOLDED_ROW_PX;
  }
  return Math.min(4_000, 64 + linesFor(chars) * 20);
};
