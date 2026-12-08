import type { DeskCommands, TimeSetting } from "../../runtime/react.tsx";
import type { Goal, JsonValue } from "../../runtime/reads.tsx";

export const JOURNAL_PAGE = 50;

export interface JournalFilter {
  readonly goal_id: string;
  readonly project: string;
  readonly since: string;
  readonly until: string;
}

export const NO_JOURNAL_FILTER: JournalFilter = Object.freeze({ goal_id: "", project: "", since: "", until: "" });

export interface JournalQuery {
  readonly limit: number;
  readonly goal_id?: string;
  readonly project?: string;
  readonly since?: number;
  readonly until?: number;
}

const LOCAL_TIME = /^(\d{4})-(\d{2})-(\d{2})T(\d{2}):(\d{2})(?::(\d{2}))?$/;

const zoneOffset = (at: number, zone: string): number => {
  const parts = new Intl.DateTimeFormat("en", {
    timeZone: zone,
    hourCycle: "h23",
    year: "numeric",
    month: "numeric",
    day: "numeric",
    hour: "numeric",
    minute: "numeric",
    second: "numeric",
  }).formatToParts(at);
  const field = (type: Intl.DateTimeFormatPartTypes): number => Number(parts.find((part) => part.type === type)?.value);
  const wall = Date.UTC(field("year"), field("month") - 1, field("day"), field("hour"), field("minute"), field("second"));
  return wall - Math.floor(at / 1000) * 1000;
};

export const zonedMillis = (text: string, zone: TimeSetting["zone"]): number => {
  const match = LOCAL_TIME.exec(text);
  if (match === null) {
    throw new RangeError(`${JSON.stringify(text)} is not a datetime-local value (YYYY-MM-DDTHH:mm[:ss])`);
  }
  const [, year = "", month = "", day = "", hour = "", minute = "", second = "0"] = match;
  const parts = [Number(year), Number(month) - 1, Number(day), Number(hour), Number(minute), Number(second)] as const;
  if (zone === null) {
    return new Date(...parts).getTime();
  }
  const wall = Date.UTC(...parts);
  const first = wall - zoneOffset(wall, zone);
  return wall - zoneOffset(first, zone);
};

export const JOURNAL_SPANS = Object.freeze(["all", "7", "30", "90", "custom"] as const);

export type JournalSpan = (typeof JOURNAL_SPANS)[number];

export const DEFAULT_SPAN: JournalSpan = "30";

export const isJournalSpan = (value: string): value is JournalSpan => (JOURNAL_SPANS as readonly string[]).includes(value);

const DAY_MS = 86_400_000;

const pad = (value: number): string => String(value).padStart(2, "0");

export const localInput = (at: number, zone: TimeSetting["zone"]): string => {
  const parts = new Intl.DateTimeFormat("en", {
    timeZone: zone ?? undefined,
    hourCycle: "h23",
    year: "numeric",
    month: "numeric",
    day: "numeric",
    hour: "numeric",
    minute: "numeric",
  }).formatToParts(at);
  const field = (type: Intl.DateTimeFormatPartTypes): number => Number(parts.find((part) => part.type === type)?.value);
  return `${field("year")}-${pad(field("month"))}-${pad(field("day"))}T${pad(field("hour"))}:${pad(field("minute"))}`;
};

export const spanFilter = (filter: JournalFilter, span: JournalSpan, now: number, zone: TimeSetting["zone"]): JournalFilter => {
  if (span === "all") {
    return { ...filter, since: "", until: "" };
  }
  if (span === "custom") {
    return filter;
  }
  return { ...filter, since: localInput(now - Number(span) * DAY_MS, zone), until: "" };
};

export const journalQuery = (filter: JournalFilter, zone: TimeSetting["zone"]): JournalQuery => ({
  limit: JOURNAL_PAGE,
  ...(filter.goal_id === "" ? {} : { goal_id: filter.goal_id }),
  ...(filter.project === "" ? {} : { project: filter.project }),
  ...(filter.since === "" ? {} : { since: zonedMillis(filter.since, zone) }),
  ...(filter.until === "" ? {} : { until: zonedMillis(filter.until, zone) }),
});

export interface GoalOption {
  readonly id: string;
  readonly title: string;
}

export const goalOptions = (goals: readonly Goal[], selected: string): readonly GoalOption[] => {
  const options = goals.map((goal) => ({ id: goal.id, title: goal.title }));
  return selected === "" || options.some((option) => option.id === selected) ? options : [...options, { id: selected, title: selected }];
};

export interface AppendForm {
  readonly summary: string;
  readonly detail: string;
  readonly goal_id: string;
  readonly project: string;
}

export const EMPTY_APPEND: AppendForm = Object.freeze({ summary: "", detail: "", goal_id: "", project: "" });

export type AppendBody = Parameters<DeskCommands["appendJournal"]>[0]["body"];

export type AppendCheck =
  | { readonly ok: true; readonly body: AppendBody }
  | { readonly ok: false; readonly error: string };

const parseDetail = (text: string): { readonly ok: true; readonly value: JsonValue } | { readonly ok: false; readonly error: string } => {
  try {
    return { ok: true, value: JSON.parse(text) as JsonValue };
  } catch (error) {
    return { ok: false, error: error instanceof Error ? error.message : String(error) };
  }
};

export const canAppend = (form: AppendForm): boolean => form.summary.trim() !== "";

export const appendBody = (form: AppendForm): AppendCheck => {
  const text = form.detail.trim();
  const detail = text === "" ? null : parseDetail(text);
  if (detail !== null && !detail.ok) {
    return { ok: false, error: detail.error };
  }
  return {
    ok: true,
    body: {
      summary: form.summary.trim(),
      ...(detail === null ? {} : { detail: detail.value }),
      ...(form.goal_id === "" ? {} : { goal_id: form.goal_id }),
      ...(form.project === "" ? {} : { project: form.project }),
    },
  };
};
