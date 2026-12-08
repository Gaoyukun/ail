import { useState } from "react";
import type { ReactNode } from "react";
import { useWords } from "../../i18n/index.ts";
import { describeError, useDeskCommands } from "../../runtime/react.tsx";
import type { ErrorSummary } from "../../runtime/react.tsx";
import { useJobLog, useRead } from "../../runtime/reads.tsx";
import type { JobDetail } from "../../runtime/views.tsx";
import { ControlBar } from "../../ui/bar.tsx";
import type { TabProps } from "../../ui/contributions.ts";
import { ControlOnly } from "../../ui/ControlOnly.tsx";
import { ErrorAlert } from "../../ui/ErrorAlert.tsx";
import { useNavigation } from "../../ui/primitives.ts";
import { RelativeTime } from "../../ui/RelativeTime.tsx";
import { VirtualList } from "../../ui/VirtualList.tsx";
import { canKill, commandPrefix } from "./derive.ts";
import styles from "./jobs.module.css";
import { JOB_WORDS } from "./words.ts";

const LINE_PX = 18;

const NONE = "—";

const KillButton = ({ job }: { readonly job: JobDetail }) => {
  const { t } = useWords(JOB_WORDS);
  const commands = useDeskCommands();
  const [pending, setPending] = useState(false);
  const [error, setError] = useState<unknown>(null);
  const kill = async (): Promise<void> => {
    setPending(true);
    setError(null);
    try {
      await commands.killJob({ params: { id: job.id }, query: {}, body: null });
    } catch (failure) {
      setError(failure);
    } finally {
      setPending(false);
    }
  };
  const problem = error === null ? null : describeError(error);
  return (
    <>
      <button type="button" className={styles.kill} disabled={pending} onClick={() => void kill()} data-write="job.kill" data-kill-job={job.id}>
        {pending ? t("jobs.killing") : t("jobs.kill")}
      </button>
      {problem === null ? null : (
        <span role="alert" className={styles.problem} data-code={problem.code} title={`${problem.code}: ${problem.message}`}>
          {problem.code} {problem.message}
        </span>
      )}
    </>
  );
};

const Fact = ({ label, name, title, children }: { readonly label: string; readonly name: string; readonly title?: string; readonly children: ReactNode }) => (
  <span className={styles.fact} data-fact={name} title={title}>
    <span className={styles.label}>{label}</span> {children}
  </span>
);

const At = ({ at }: { readonly at: number | null }) => (at === null ? NONE : <RelativeTime at={at} />);

const JobHead = ({ job }: { readonly job: JobDetail }) => {
  const { t } = useWords(JOB_WORDS);
  const navigate = useNavigation();
  const sessionId = job.session_id;
  return (
    <div className={styles.head} data-job-head={job.id} data-job-state={job.state}>
      <code className={styles.command} title={job.command}>
        {commandPrefix(job.command)}
      </code>
      <span className={styles.client} data-fact="client" title={job.resource === null ? job.client : `${job.client} · ${job.resource}`}>
        {job.client}
        {job.resource === null ? null : <span data-fact="resource"> · {job.resource}</span>}
      </span>
      {sessionId === null ? (
        <span className={styles.client} data-fact="session">
          {t("jobs.no_session")}
        </span>
      ) : (
        <button
          type="button"
          className={styles.link}
          title={`${t("jobs.session")} ${sessionId}`}
          onClick={() => navigate({ view: "session", session_id: sessionId })}
          data-job-session={sessionId}
        >
          {sessionId}
        </button>
      )}
      <span className={styles.state} data-job-status={job.state}>
        {t(`jobs.state.${job.state}`)}
      </span>
      {job.exit_code === null ? null : (
        <Fact label={t("jobs.exit_code")} name="exit_code">
          {job.exit_code}
        </Fact>
      )}
      <Fact label={t("jobs.started_at")} name="started_at">
        <At at={job.started_at ?? job.created_at} />
      </Fact>
      {job.ended_at === null ? null : (
        <Fact label={t("jobs.ended_at")} name="ended_at">
          <At at={job.ended_at} />
        </Fact>
      )}
      <ControlOnly>{canKill(job) ? <KillButton job={job} /> : null}</ControlOnly>
    </div>
  );
};

const LogAlert = ({ error, action }: { readonly error: ErrorSummary; readonly action: ReactNode }) => (
  <div role="alert" className={styles.alert} data-code={error.code}>
    <strong className={styles.code}>{error.code}</strong>
    <span>{error.message}</span>
    {action}
  </div>
);

const lineAt = (lines: readonly string[], index: number): string => {
  const line = lines[index];
  if (line === undefined) {
    throw new RangeError(`the job log has ${lines.length} lines, asked for line ${index}`);
  }
  return line;
};

const JobLogView = ({ jobId }: { readonly jobId: string }) => {
  const { t } = useWords(JOB_WORDS);
  const { state, loadOlder } = useJobLog(jobId);
  const hasOlder = state.status === "ready" && state.start > 0;
  return (
    <section className={styles.log} data-job-log={jobId} data-status={state.status} data-start={state.start} data-end={state.end} data-lines={state.lines.length}>
      {state.error === null ? null : <LogAlert error={state.error} action={null} />}
      {state.olderError === null ? null : (
        <LogAlert
          error={state.olderError}
          action={
            <button type="button" onClick={loadOlder}>
              {t("jobs.retry")}
            </button>
          }
        />
      )}
      <div className={styles.top}>
        {state.status === "loading" ? <span>{t("jobs.log_loading")}</span> : null}
        {hasOlder ? (
          <button type="button" disabled={state.olderLoading} onClick={loadOlder} data-load-older="">
            {state.olderLoading ? t("jobs.loading_older") : t("jobs.load_older")}
          </button>
        ) : null}
        {state.status === "ready" && !hasOlder ? <span data-log-beginning="">{t("jobs.beginning")}</span> : null}
      </div>
      <VirtualList
        label={t("jobs.log")}
        count={state.lines.length}
        rowKey={(index) => String(state.first + index)}
        estimateSize={() => LINE_PX}
        onNearStart={loadOlder}
        renderRow={(index) => (
          <pre className={styles.line} data-line={state.first + index}>
            {lineAt(state.lines, index)}
          </pre>
        )}
      />
    </section>
  );
};

export const JobTab = ({ target }: TabProps<"job">) => {
  const { t } = useWords(JOB_WORDS);
  const read = useRead("JobGet", { params: { id: target.job_id }, query: {}, body: null });
  return (
    <div className={styles.tab} data-job-tab={target.job_id}>
      {read.status === "loading" ? <p className={styles.muted}>{t("jobs.loading")}</p> : null}
      {read.status === "error" ? <ErrorAlert error={read.error} /> : null}
      {read.status === "ready" ? (
        <>
          <ControlBar>
            <JobHead job={read.data} />
          </ControlBar>
          <JobLogView key={target.job_id} jobId={target.job_id} />
        </>
      ) : null}
    </div>
  );
};
