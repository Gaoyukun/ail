import { useLanguage, useTimeSetting } from "../runtime/react.tsx";
import type { Language, TimeSetting } from "../runtime/react.tsx";
import { dateTokens } from "../runtime/reads.tsx";
import { useClock } from "./primitives.ts";

const units: readonly (readonly [Intl.RelativeTimeFormatUnit, number])[] = Object.freeze([
  ["day", 86_400_000],
  ["hour", 3_600_000],
  ["minute", 60_000],
  ["second", 1_000],
] as const);

export const formatRelative = (now: number, at: number, language: Language): string => {
  const format = new Intl.RelativeTimeFormat(language, { numeric: "auto" });
  const delta = at - now;
  for (const [unit, size] of units) {
    if (Math.abs(delta) >= size || unit === "second") {
      return format.format(Math.trunc(delta / size), unit);
    }
  }
  return format.format(0, "second");
};

export const formatAbsolute = (at: number, language: Language, time: TimeSetting): string =>
  new Intl.DateTimeFormat(language, {
    dateStyle: "medium",
    timeStyle: "medium",
    hourCycle: "h23",
    timeZone: time.zone ?? undefined,
  }).format(at);

type Field = "year" | "month" | "day" | "hour" | "minute";

const zoned = (at: number, time: TimeSetting): Readonly<Record<Field, string>> => {
  const parts = new Intl.DateTimeFormat("en", {
    year: "numeric",
    month: "2-digit",
    day: "2-digit",
    hour: "2-digit",
    minute: "2-digit",
    hourCycle: "h23",
    timeZone: time.zone ?? undefined,
  }).formatToParts(at);
  const part = (type: Field): string => {
    const value = parts.find((item) => item.type === type)?.value;
    if (value === undefined) {
      throw new Error(`the date formatter left out the ${type}`);
    }
    return value;
  };
  return { year: part("year"), month: part("month"), day: part("day"), hour: part("hour"), minute: part("minute") };
};

export const formatDate = (at: number, time: TimeSetting): string => {
  const { year, month, day, hour, minute } = zoned(at, time);
  const fields: Readonly<Record<string, string>> = { yyyy: year, yy: year.slice(-2), MM: month, dd: day, HH: hour, mm: minute };
  return time.date_format.replace(dateTokens(), (token) => fields[token] ?? token);
};

export const formatShort = (at: number, time: TimeSetting): string => {
  const { month, day, hour, minute } = zoned(at, time);
  return `${month}/${day} ${hour}:${minute}`;
};

export const formatClock = (at: number, time: TimeSetting): string => {
  const { hour, minute } = zoned(at, time);
  return `${hour}:${minute}`;
};

const dateOf = ({ year, month, day }: Readonly<Record<Field, string>>): string => `${year}-${month}-${day}`;

export const formatRecent = (at: number, now: number, time: TimeSetting): string =>
  dateOf(zoned(at, time)) === dateOf(zoned(now, time)) ? formatClock(at, time) : formatShort(at, time);

const two = (value: number): string => String(value).padStart(2, "0");

export const formatElapsed = (ms: number): string => {
  const seconds = Math.max(0, Math.floor(ms / 1000));
  if (seconds < 60) {
    return `${seconds}s`;
  }
  const minutes = Math.floor(seconds / 60);
  if (minutes < 60) {
    return seconds % 60 === 0 ? `${minutes}m` : `${minutes}m ${two(seconds % 60)}s`;
  }
  const hours = Math.floor(minutes / 60);
  return minutes % 60 === 0 ? `${hours}h` : `${hours}h ${minutes % 60}m`;
};

export const RelativeTime = ({ at }: { readonly at: number }) => {
  const language = useLanguage();
  const time = useTimeSetting();
  const now = useClock("second");
  return (
    <time dateTime={new Date(at).toISOString()} title={formatAbsolute(at, language, time)}>
      {formatRelative(now, at, language)}
    </time>
  );
};
