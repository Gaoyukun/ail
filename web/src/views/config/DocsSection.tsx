import { useState } from "react";
import { useWords } from "../../i18n/index.ts";
import { useAllPages, useRead } from "../../runtime/reads.tsx";
import { ErrorAlert } from "../../ui/ErrorAlert.tsx";
import { Markdown } from "../../ui/rich.tsx";
import styles from "./config.module.css";
import { Block } from "./parts.tsx";
import { CONFIG_WORDS } from "./words.ts";

export const docListQuery = (filter: string, since: number | null): { readonly query?: string; readonly since?: number } => ({
  ...(filter.trim() === "" ? {} : { query: filter.trim() }),
  ...(since === null ? {} : { since }),
});

const DocBody = ({ name }: { readonly name: string }) => {
  const { t } = useWords(CONFIG_WORDS);
  const pages = useAllPages("DocRead", { params: {}, query: { name }, body: null });
  if (pages.status === "loading") {
    return <p className={styles.empty}>{t("config.loading")}</p>;
  }
  if (pages.status === "error") {
    return <ErrorAlert error={pages.error} />;
  }
  return (
    <article className={styles.doc} data-doc-body={name}>
      <Markdown text={pages.data.map((page) => page.content).join("")} />
    </article>
  );
};

export const DocsSection = () => {
  const { t } = useWords(CONFIG_WORDS);
  const [filter, setFilter] = useState("");
  const [cursors, setCursors] = useState<readonly number[]>([]);
  const [open, setOpen] = useState<string | null>(null);
  const list = useRead("DocList", { params: {}, query: docListQuery(filter, cursors.at(-1) ?? null), body: null });
  const next = list.status === "ready" ? list.data.next_since : null;
  return (
    <Block id="docs">
      <label className={styles.field}>
        <span>{t("docs.filter")}</span>
        <input
          value={filter}
          onChange={(event) => {
            setFilter(event.target.value);
            setCursors([]);
          }}
          data-filter="docs"
        />
      </label>
      {list.status === "loading" ? <p className={styles.empty}>{t("config.loading")}</p> : null}
      {list.status === "error" ? <ErrorAlert error={list.error} /> : null}
      {list.status === "ready" && list.data.items.length === 0 ? <p className={styles.empty}>{t("docs.empty")}</p> : null}
      {list.status === "ready" ? (
        <ul className={styles.docs}>
          {list.data.items.map((doc) => (
            <li key={doc.name}>
              <button
                type="button"
                className={styles.link}
                aria-pressed={open === doc.name}
                onClick={() => setOpen(open === doc.name ? null : doc.name)}
                data-doc={doc.name}
              >
                {doc.name}
              </button>
              <span className={styles.empty}> · {doc.bytes} B</span>
            </li>
          ))}
        </ul>
      ) : null}
      <div className={styles.actions}>
        <button type="button" disabled={cursors.length === 0} onClick={() => setCursors(cursors.slice(0, -1))} data-page="previous">
          {t("docs.previous")}
        </button>
        <button
          type="button"
          disabled={next === null}
          onClick={() => {
            if (next !== null) {
              setCursors([...cursors, next]);
            }
          }}
          data-page="next"
        >
          {t("docs.next")}
        </button>
      </div>
      {open === null ? null : <DocBody key={open} name={open} />}
    </Block>
  );
};
