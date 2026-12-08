import { diffLines } from "diff";

export interface DiffRow {
  readonly kind: "added" | "removed" | "same";
  readonly before: number | null;
  readonly after: number | null;
  readonly text: string;
}

const linesOf = (value: string): string[] => value.replace(/\n$/, "").split("\n");

export const diffRows = (before: string, after: string): DiffRow[] => {
  const rows: DiffRow[] = [];
  let left = 1;
  let right = 1;
  for (const change of diffLines(before, after)) {
    for (const text of linesOf(change.value)) {
      if (change.added) {
        rows.push({ kind: "added", before: null, after: right, text });
        right += 1;
      } else if (change.removed) {
        rows.push({ kind: "removed", before: left, after: null, text });
        left += 1;
      } else {
        rows.push({ kind: "same", before: left, after: right, text });
        left += 1;
        right += 1;
      }
    }
  }
  return rows;
};

export const diffRowKey = (row: DiffRow): string => `${row.before ?? "-"}:${row.after ?? "-"}`;
