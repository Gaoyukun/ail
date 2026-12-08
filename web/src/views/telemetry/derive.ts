import type { ReadOutput } from "../../runtime/reads.tsx";

export const MINUTE_MS = 60_000;

export const HOUR_MS = 60 * MINUTE_MS;

export const DAY_MS = 24 * HOUR_MS;

export const SPANS: readonly number[] = Object.freeze([15 * MINUTE_MS, HOUR_MS, 6 * HOUR_MS, DAY_MS, 7 * DAY_MS]);

export const BUCKETS: readonly number[] = Object.freeze([MINUTE_MS, 5 * MINUTE_MS, 30 * MINUTE_MS, HOUR_MS, 6 * HOUR_MS]);

export const DEFAULT_SPAN = HOUR_MS;

export const DEFAULT_BUCKET = 5 * MINUTE_MS;

export const SLOW_LIMIT = 10;

export const CALLS_PAGE = 50;

export interface TelemetryWindow {
  readonly from: number;
  readonly to: number;
}

export const windowOf = (anchor: number, span: number): TelemetryWindow => ({ from: anchor - span, to: anchor });

export interface PanelParams {
  readonly span: number;
  readonly bucket: number;
  readonly goal_id: string;
}

export const DEFAULT_PANEL: PanelParams = Object.freeze({ span: DEFAULT_SPAN, bucket: DEFAULT_BUCKET, goal_id: "" });

export interface PanelQuery extends TelemetryWindow {
  readonly bucket_ms: number;
  readonly goal_id?: string;
}

export const panelQuery = (anchor: number, params: PanelParams): PanelQuery => ({
  ...windowOf(anchor, params.span),
  bucket_ms: params.bucket,
  ...(params.goal_id === "" ? {} : { goal_id: params.goal_id }),
});

export const slowQuery = (anchor: number, span: number): TelemetryWindow & { readonly limit: number } => ({
  ...windowOf(anchor, span),
  limit: SLOW_LIMIT,
});

export const callsQuery = (cursor: number | null): { readonly after_seq?: number; readonly limit: number } =>
  cursor === null ? { limit: CALLS_PAGE } : { after_seq: cursor, limit: CALLS_PAGE };

export const percent = (value: number, max: number): number => (max <= 0 ? 0 : Math.min(100, Math.max(0, (value / max) * 100)));

export const maxOf = (values: readonly number[]): number => values.reduce((max, value) => Math.max(max, value), 0);

export const LEAVES = Object.freeze(["active_compute_ms", "async_background_ms", "system_queue_wait_ms", "human_wait_ms"] as const);

export type Leaf = (typeof LEAVES)[number];

export type Effort = ReadOutput<"TelemetryPanel">["buckets"][number]["effort"];

export const leafTotal = (effort: Effort): number => LEAVES.reduce((sum, leaf) => sum + effort.leaves[leaf], 0);

export interface Segment {
  readonly leaf: Leaf;
  readonly width: number;
}

export const stack = (effort: Effort, max: number): readonly Segment[] =>
  LEAVES.map((leaf) => ({ leaf, width: percent(effort.leaves[leaf], max) }));

export interface Span {
  readonly started_at_ms: number;
  readonly ended_at_ms: number;
}

export interface Range {
  readonly start: number;
  readonly end: number;
}

export const rangeOf = (spans: readonly Span[]): Range | null =>
  spans.length === 0
    ? null
    : spans.reduce<Range>(
        (range, span) => ({ start: Math.min(range.start, span.started_at_ms), end: Math.max(range.end, span.ended_at_ms) }),
        { start: Infinity, end: -Infinity },
      );

export interface Placement {
  readonly left: number;
  readonly width: number;
}

export const place = (span: Span, range: Range): Placement => {
  const length = range.end - range.start;
  if (length <= 0) {
    return { left: 0, width: 100 };
  }
  const left = percent(span.started_at_ms - range.start, length);
  return { left, width: Math.min(100 - left, percent(span.ended_at_ms - span.started_at_ms, length)) };
};

export const formatDuration = (ms: number): string => {
  if (ms < 1_000) {
    return `${Math.round(ms)} ms`;
  }
  if (ms < MINUTE_MS) {
    return `${(ms / 1_000).toFixed(1)} s`;
  }
  if (ms < HOUR_MS) {
    return `${(ms / MINUTE_MS).toFixed(1)} min`;
  }
  return `${(ms / HOUR_MS).toFixed(1)} h`;
};

export const formatSpan = (ms: number): string => {
  if (ms % DAY_MS === 0) {
    return `${ms / DAY_MS} d`;
  }
  if (ms % HOUR_MS === 0) {
    return `${ms / HOUR_MS} h`;
  }
  return `${ms / MINUTE_MS} min`;
};

export const sharePercent = (share: number): string => `${(share * 100).toFixed(1)}%`;

export const presentEntries = <T,>(record: Readonly<Partial<Record<string, T>>>): readonly (readonly [string, T])[] =>
  Object.entries(record).flatMap(([key, value]) => (value === undefined ? [] : [[key, value] as const]));

export const countEntries = (counts: Readonly<Partial<Record<string, number>>>): readonly (readonly [string, number])[] =>
  presentEntries(counts).filter(([, count]) => count !== 0);

export const keyed = <T,>(items: readonly T[], keyOf: (item: T) => string): readonly { readonly key: string; readonly item: T }[] => {
  const seen = new Map<string, number>();
  return items.map((item) => {
    const base = keyOf(item);
    const count = seen.get(base) ?? 0;
    seen.set(base, count + 1);
    return { key: count === 0 ? base : `${base}#${count}`, item };
  });
};
