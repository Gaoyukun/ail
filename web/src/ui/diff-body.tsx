import { useMemo } from "react";
import { diffRowKey, diffRows } from "./diff-rows.ts";
import type { DiffViewProps } from "./rich.tsx";
import styles from "./rich.module.css";

const MARKS = Object.freeze({ added: "+", removed: "-", same: " " });

const DiffBody = ({ before, after }: DiffViewProps) => {
  const rows = useMemo(() => diffRows(before, after), [before, after]);
  return (
    <pre className={styles.diff}>
      {rows.map((row) => (
        <div key={diffRowKey(row)} className={styles.diffLine} data-kind={row.kind}>
          <span className={styles.lineNumber} aria-hidden="true">
            {row.before ?? ""}
          </span>
          <span className={styles.lineNumber} aria-hidden="true">
            {row.after ?? ""}
          </span>
          <span className={styles.mark}>{MARKS[row.kind]}</span>
          <span>{row.text}</span>
        </div>
      ))}
    </pre>
  );
};

export default DiffBody;
