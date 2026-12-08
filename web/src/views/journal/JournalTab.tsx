import { useWorld } from "@ail/ui-sdk";
import type { WorldSnapshot } from "@ail/ui-sdk";
import { useState } from "react";
import { useWords } from "../../i18n/index.ts";
import { useDeskCommands, useLanguage, useTimeSetting } from "../../runtime/react.tsx";
import { useRead, useSeqPages } from "../../runtime/reads.tsx";
import type { Goal, ReadOutput } from "../../runtime/reads.tsx";
import { ControlOnly } from "../../ui/ControlOnly.tsx";
import { GoalSwitch } from "../../ui/GoalSwitch.tsx";
import { ErrorAlert } from "../../ui/ErrorAlert.tsx";
import { useClock, useNavigation } from "../../ui/primitives.ts";
import { formatAbsolute, formatShort } from "../../ui/RelativeTime.tsx";
import { fill } from "../../ui/workflow-words.ts";
import {
  DEFAULT_SPAN,
  EMPTY_APPEND,
  JOURNAL_SPANS,
  NO_JOURNAL_FILTER,
  appendBody,
  canAppend,
  goalOptions,
  isJournalSpan,
  journalQuery,
  spanFilter,
} from "./derive.ts";
import type { AppendForm, JournalFilter, JournalQuery, JournalSpan } from "./derive.ts";
import styles from "./journal.module.css";
import { JOURNAL_WORDS } from "./words.ts";

type JournalEntry = ReadOutput<"JournalList">["items"][number];

const NO_INPUT = Object.freeze({ params: {}, query: {}, body: null });

const selectGoals = (world: WorldSnapshot): readonly Goal[] => world.goals;

const useGoalTitle = (): ((id: string) => string) => {
  const goals = useWorld(selectGoals);
  return (id) => goals.find((goal) => goal.id === id)?.title ?? id;
};

const GoalSelect = ({ value, onChange }: { readonly value: string; readonly onChange: (value: string) => void }) => {
  const { t } = useWords(JOURNAL_WORDS);
  const options = goalOptions(useWorld(selectGoals), value);
  return (
    <select
      className={styles.select}
      value={value}
      aria-label={t("journal.goal")}
      onChange={(event) => onChange(event.target.value)}
      data-field="filter.goal_id"
    >
      <option value="">{t("journal.goal_all")}</option>
      {options.map((goal) => (
        <option key={goal.id} value={goal.id}>
          {goal.title}
        </option>
      ))}
    </select>
  );
};

const ProjectSelect = ({ value, onChange }: { readonly value: string; readonly onChange: (value: string) => void }) => {
  const { t } = useWords(JOURNAL_WORDS);
  const projects = useRead("ProjectList", NO_INPUT);
  if (projects.status === "error") {
    return <ErrorAlert error={projects.error} />;
  }
  const names = projects.status === "ready" ? projects.data.items.map((project) => project.name) : [];
  return (
    <select
      className={styles.select}
      value={value}
      aria-label={t("journal.project")}
      onChange={(event) => onChange(event.target.value)}
      data-field="filter.project"
    >
      <option value="">{t("journal.project_all")}</option>
      {[...names, ...(value === "" || names.includes(value) ? [] : [value])].map((project) => (
        <option key={project} value={project}>
          {project}
        </option>
      ))}
    </select>
  );
};

const Window = ({
  filter,
  note,
  onChange,
}: {
  readonly filter: JournalFilter;
  readonly note: string;
  readonly onChange: (next: JournalFilter) => void;
}) => {
  const { t } = useWords(JOURNAL_WORDS);
  const { zone } = useTimeSetting();
  return (
    <span className={styles.window} title={note} data-zone={zone ?? "local"}>
      <input
        type="datetime-local"
        className={styles.time}
        value={filter.since}
        aria-label={t("journal.since")}
        onChange={(event) => onChange({ ...filter, since: event.target.value })}
        data-field="filter.since"
      />
      <span aria-hidden="true">–</span>
      <input
        type="datetime-local"
        className={styles.time}
        value={filter.until}
        aria-label={t("journal.until")}
        onChange={(event) => onChange({ ...filter, until: event.target.value })}
        data-field="filter.until"
      />
    </span>
  );
};

const Filters = ({
  filter,
  span,
  onChange,
}: {
  readonly filter: JournalFilter;
  readonly span: JournalSpan;
  readonly onChange: (next: JournalFilter, span: JournalSpan) => void;
}) => {
  const { t } = useWords(JOURNAL_WORDS);
  const { zone } = useTimeSetting();
  const now = useClock("minute");
  const note = zone === null ? t("journal.zone.local") : fill(t("journal.zone.named"), { zone });
  return (
    <>
      <GoalSelect value={filter.goal_id} onChange={(goal_id) => onChange({ ...filter, goal_id }, span)} />
      <ProjectSelect value={filter.project} onChange={(project) => onChange({ ...filter, project }, span)} />
      <select
        className={styles.select}
        value={span}
        aria-label={t("journal.span")}
        title={note}
        onChange={(event) => {
          const value = event.currentTarget.value;
          if (isJournalSpan(value)) {
            onChange(spanFilter(filter, value, now, zone), value);
          }
        }}
        data-field="filter.span"
      >
        {JOURNAL_SPANS.map((item) => (
          <option key={item} value={item}>
            {t(`journal.span.${item}`)}
          </option>
        ))}
      </select>
      {span === "custom" ? <Window filter={filter} note={note} onChange={(next) => onChange(next, span)} /> : null}
    </>
  );
};

type AppendDraft = Pick<AppendForm, "summary" | "detail">;

const EMPTY_DRAFT: AppendDraft = Object.freeze({ summary: EMPTY_APPEND.summary, detail: EMPTY_APPEND.detail });

const AppendEntry = ({ goal, project }: { readonly goal: string; readonly project: string }) => {
  const { t } = useWords(JOURNAL_WORDS);
  const commands = useDeskCommands();
  const title = useGoalTitle();
  const [draft, setDraft] = useState<AppendDraft>(EMPTY_DRAFT);
  const [invalid, setInvalid] = useState<string | null>(null);
  const [pending, setPending] = useState(false);
  const [error, setError] = useState<unknown>(null);
  const form: AppendForm = { ...draft, goal_id: goal, project };
  const scope =
    goal === "" && project === ""
      ? t("journal.scope.none")
      : fill(t(goal === "" ? "journal.scope.project" : project === "" ? "journal.scope.goal" : "journal.scope.both"), { goal: title(goal), project });
  const submit = async (): Promise<void> => {
    const checked = appendBody(form);
    if (!checked.ok) {
      setInvalid(checked.error);
      return;
    }
    setInvalid(null);
    setError(null);
    setPending(true);
    try {
      await commands.appendJournal({ params: {}, query: {}, body: checked.body });
      setDraft(EMPTY_DRAFT);
    } catch (failure) {
      setError(failure);
    } finally {
      setPending(false);
    }
  };
  const ready = !pending && canAppend(form);
  return (
    <form
      className={styles.append}
      data-write="journal.append"
      onSubmit={(submitted) => {
        submitted.preventDefault();
        void submit();
      }}
    >
      <p className={styles.scope} data-append-scope="">
        {scope}
      </p>
      <div className={styles.appendRow}>
        <textarea
          className={styles.summaryInput}
          value={draft.summary}
          rows={2}
          aria-label={t("journal.placeholder")}
          placeholder={t("journal.placeholder")}
          onChange={(event) => setDraft({ ...draft, summary: event.target.value })}
          onKeyDown={(event) => {
            if (event.key === "Enter" && (event.ctrlKey || event.metaKey) && ready) {
              event.preventDefault();
              void submit();
            }
          }}
          data-field="append.summary"
        />
        <button type="submit" data-variant="primary" disabled={!ready} data-append="">
          {pending ? t("journal.appending") : t("journal.append_submit")}
        </button>
      </div>
      <details className={styles.detailInput}>
        <summary>{t("journal.detail_json")}</summary>
        <textarea
          value={draft.detail}
          rows={3}
          className={styles.code}
          aria-label={t("journal.detail_json")}
          aria-invalid={invalid !== null}
          onChange={(event) => {
            setInvalid(null);
            setDraft({ ...draft, detail: event.target.value });
          }}
          data-field="append.detail"
        />
      </details>
      {invalid === null ? null : (
        <p role="alert" className={styles.invalid} data-detail-invalid="">
          {t("journal.detail_invalid")}: {invalid}
        </p>
      )}
      {error === null ? null : <ErrorAlert error={error} />}
    </form>
  );
};

const Refs = ({ entry }: { readonly entry: JournalEntry }) => {
  const { t } = useWords(JOURNAL_WORDS);
  const navigate = useNavigation();
  const { goal_id: goal, workflow_id: workflow, session_id: session, client } = entry;
  if (workflow === null && session === null && client === null) {
    return null;
  }
  return (
    <span className={styles.refs}>
      {workflow === null ? null : (
        <span>
          {t("journal.workflow")}{" "}
          {goal === null ? (
            <code className={styles.id}>{workflow}</code>
          ) : (
            <button
              type="button"
              className={styles.link}
              onClick={() => navigate({ view: "goal", goal_id: goal, workflow_id: workflow })}
              data-open-workflow={workflow}
            >
              {workflow}
            </button>
          )}
        </span>
      )}
      {session === null ? null : (
        <span>
          {t("journal.session")}{" "}
          <button type="button" className={styles.link} onClick={() => navigate({ view: "session", session_id: session })} data-open-session={session}>
            {session}
          </button>
        </span>
      )}
      {client === null ? null : (
        <span data-client={client}>
          {t("journal.client")} <code className={styles.id}>{client}</code>
        </span>
      )}
    </span>
  );
};

const hasDetail = (entry: JournalEntry): boolean =>
  entry.workflow_id !== null || entry.session_id !== null || entry.client !== null || entry.detail !== null;

const EntryRow = ({ entry, title }: { readonly entry: JournalEntry; readonly title: (id: string) => string }) => {
  const { t } = useWords(JOURNAL_WORDS);
  const navigate = useNavigation();
  const language = useLanguage();
  const time = useTimeSetting();
  const [open, setOpen] = useState(false);
  const goal = entry.goal_id;
  return (
    <tr className={styles.entry} data-journal-entry={entry.seq} data-kind={entry.kind}>
      <td className={styles.when}>
        <time dateTime={new Date(entry.at).toISOString()} title={formatAbsolute(entry.at, language, time)}>
          {formatShort(entry.at, time)}
        </time>
      </td>
      <td className={styles.kindCell}>
        <code className={styles.kind}>{entry.kind}</code>
      </td>
      <td>
        {goal === null ? null : (
          <button type="button" className={styles.goalLink} onClick={() => navigate({ view: "goal", goal_id: goal })} data-open-goal={goal}>
            {title(goal)}
          </button>
        )}
      </td>
      <td>{entry.project === null ? null : <span data-project={entry.project}>{entry.project}</span>}</td>
      <td className={styles.summaryCell}>
        <span className={styles.summary}>{entry.summary}</span>
        {hasDetail(entry) ? (
          <button type="button" className={styles.more} aria-expanded={open} onClick={() => setOpen(!open)} data-detail-toggle="">
            {open ? "▾" : "▸"} {t("journal.detail")}
          </button>
        ) : null}
        {open ? (
          <div className={styles.detail} data-detail="">
            <Refs entry={entry} />
            {entry.detail === null ? null : <pre className={styles.json}>{JSON.stringify(entry.detail, null, 2)}</pre>}
          </div>
        ) : null}
      </td>
    </tr>
  );
};

const Entries = ({ query }: { readonly query: JournalQuery }) => {
  const { t } = useWords(JOURNAL_WORDS);
  const title = useGoalTitle();
  const pages = useSeqPages("JournalList", { params: {}, query, body: null });
  return (
    <section className={styles.entries} aria-label="Journal">
      {pages.status === "loading" ? <p className={styles.muted}>{t("journal.loading")}</p> : null}
      {pages.status === "error" ? <ErrorAlert error={pages.error} /> : null}
      {pages.status === "ready" && pages.items.length === 0 ? <p className={styles.muted}>{t("journal.empty")}</p> : null}
      {pages.items.length === 0 ? null : (
        <table className={styles.table} data-journal-list="">
          <thead>
            <tr>
              <th scope="col">{t("journal.time")}</th>
              <th scope="col">{t("journal.kind")}</th>
              <th scope="col">{t("journal.goal")}</th>
              <th scope="col">{t("journal.project")}</th>
              <th scope="col">{t("journal.summary")}</th>
            </tr>
          </thead>
          <tbody>
            {pages.items.map((entry) => (
              <EntryRow key={entry.seq} entry={entry} title={title} />
            ))}
          </tbody>
        </table>
      )}
      {pages.hasMore ? (
        <button type="button" className={styles.older} disabled={pages.loadingMore} onClick={pages.loadMore} data-page="older">
          {t("journal.older")}
        </button>
      ) : pages.status === "ready" && pages.items.length > 0 ? (
        <p className={styles.muted} data-journal-end="">
          {t("journal.end")}
        </p>
      ) : null}
    </section>
  );
};

export const JournalTab = () => {
  const { zone } = useTimeSetting();
  const now = useClock("minute");
  const [filter, setFilter] = useState<JournalFilter>(() => spanFilter(NO_JOURNAL_FILTER, DEFAULT_SPAN, now, zone));
  const [span, setSpan] = useState<JournalSpan>(DEFAULT_SPAN);
  return (
    <div className={styles.tab} data-journal-tab="">
      <GoalSwitch current="journal">
        <Filters
          filter={filter}
          span={span}
          onChange={(next, nextSpan) => {
            setFilter(next);
            setSpan(nextSpan);
          }}
        />
      </GoalSwitch>
      <ControlOnly>
        <AppendEntry goal={filter.goal_id} project={filter.project} />
      </ControlOnly>
      <Entries query={journalQuery(filter, zone)} />
    </div>
  );
};
