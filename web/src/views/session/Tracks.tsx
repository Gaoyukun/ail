import { useWords } from "../../i18n/index.ts";
import type { Job, SubCall } from "../../runtime/views.tsx";
import { AnchoredPopover } from "../../ui/anchored.tsx";
import { useClock, useNavigation, useTabOverlayState } from "../../ui/primitives.ts";
import { formatElapsed } from "../../ui/RelativeTime.tsx";
import { jobTone } from "../../ui/session-state.ts";
import { StatusRing } from "../../ui/StatusRing.tsx";
import { callTone, callTrack, jobTrack } from "./derive.ts";
import type { TrackCounts } from "./derive.ts";
import styles from "./session.module.css";
import { SESSION_WORDS } from "./words.ts";

const fill = (template: string, n: number): string => template.replace("{n}", String(n));

const Segments = ({ counts, running, idle }: { readonly counts: TrackCounts; readonly running: string; readonly idle: string }) => {
  const { t } = useWords(SESSION_WORDS);
  return (
    <>
      <span className={styles.seg} data-tone={counts.running > 0 ? "running" : "idle"}>
        {counts.running > 0 ? <StatusRing /> : null}
        {counts.running > 0 ? fill(running, counts.running) : fill(idle, counts.total)}
      </span>
      {counts.failed > 0 ? (
        <span className={styles.seg} data-tone="failed">
          <span className={styles.dot} data-tone="failed" aria-hidden="true" />
          {fill(t("pill.failed"), counts.failed)}
        </span>
      ) : null}
      {counts.done > 0 ? (
        <span className={styles.seg} data-tone="done">
          <span className={styles.dot} data-tone="done" aria-hidden="true" />
          {fill(t("pill.done"), counts.done)}
        </span>
      ) : null}
      {counts.stopped > 0 ? (
        <span className={styles.seg} data-tone="stopped">
          <span className={styles.dot} data-tone="stopped" aria-hidden="true" />
          {fill(t("pill.stopped"), counts.stopped)}
        </span>
      ) : null}
    </>
  );
};

const JobRow = ({ job, now }: { readonly job: Job; readonly now: number }) => {
  const { t } = useWords(SESSION_WORDS);
  const navigate = useNavigation();
  const tone = jobTone(job);
  return (
    <li className={styles.trackRow} data-tone={tone} data-job={job.id} data-state={job.state}>
      <span className={styles.rowMark} aria-hidden="true">
        {tone === "running" ? <StatusRing /> : <span className={styles.dot} data-tone={tone} />}
      </span>
      <div className={styles.rowBody}>
        <div className={styles.rowTop}>
          <span className={styles.kind}>&gt;_ {t("pill.command")}</span>
          <code className={styles.rowSummary} title={job.command}>
            {job.command}
          </code>
        </div>
        <div className={styles.rowFacts}>
          <span>{job.client}</span>
          <span>{t(`job.${job.state}`)}</span>
          {job.exit_code === null ? null : (
            <span className={job.exit_code === 0 ? undefined : styles.bad}>{fill(t("pill.exit"), job.exit_code)}</span>
          )}
          <span>{formatElapsed((job.ended_at ?? now) - (job.started_at ?? job.created_at))}</span>
          <button type="button" className={styles.rowLink} onClick={() => navigate({ view: "job", job_id: job.id })} data-job-log={job.id}>
            {t("pill.log")}
          </button>
        </div>
      </div>
    </li>
  );
};

const CallRow = ({ call, now }: { readonly call: SubCall; readonly now: number }) => {
  const { t } = useWords(SESSION_WORDS);
  const navigate = useNavigation();
  const tone = callTone(call);
  return (
    <li className={styles.trackRow} data-tone={tone} data-sub-call={call.id}>
      <span className={styles.rowMark} aria-hidden="true">
        {tone === "running" ? <StatusRing /> : <span className={styles.dot} data-tone={tone} />}
      </span>
      <div className={styles.rowBody}>
        <div className={styles.rowTop}>
          <span className={styles.rowTitle}>{call.preset}</span>
          <span className={styles.badge}>{t(`call.${call.state}`)}</span>
        </div>
        <div className={styles.rowFacts}>
          <span>{formatElapsed((call.ended_at ?? now) - call.created_at)}</span>
          <button
            type="button"
            className={styles.rowLink}
            onClick={() => navigate({ view: "session", session_id: call.child_session_id })}
            data-open-call={call.child_session_id}
          >
            {t("pill.open")}
          </button>
        </div>
      </div>
    </li>
  );
};

const JobPill = ({ tabId, jobs }: { readonly tabId: string; readonly jobs: readonly Job[] }) => {
  const { t } = useWords(SESSION_WORDS);
  const [open, setOpen] = useTabOverlayState(tabId);
  const now = useClock("second");
  const counts = jobTrack(jobs);
  return (
    <AnchoredPopover
      open={open}
      onOpenChange={setOpen}
      role="region"
      label={t("pill.jobs_title")}
      size="wide"
      trigger={
        <button type="button" className={styles.pill} data-track="jobs" data-failed={counts.failed > 0}>
          <Segments counts={counts} running={t("pill.jobs_running")} idle={t("pill.jobs")} />
        </button>
      }
    >
      <div className={styles.popHead}>
        <span>{t("pill.jobs_title")}</span>
        <span className={styles.count}>{jobs.length}</span>
      </div>
      <ul className={styles.trackList}>
        {jobs.map((job) => (
          <JobRow key={job.id} job={job} now={now} />
        ))}
      </ul>
    </AnchoredPopover>
  );
};

const CallPill = ({ tabId, calls }: { readonly tabId: string; readonly calls: readonly SubCall[] }) => {
  const { t } = useWords(SESSION_WORDS);
  const [open, setOpen] = useTabOverlayState(tabId);
  const now = useClock("second");
  const counts = callTrack(calls);
  return (
    <AnchoredPopover
      open={open}
      onOpenChange={setOpen}
      role="region"
      label={t("pill.calls_title")}
      size="wide"
      trigger={
        <button type="button" className={styles.pill} data-track="calls" data-failed={counts.failed > 0}>
          <Segments counts={counts} running={t("pill.calls_running")} idle={t("pill.calls")} />
        </button>
      }
    >
      <div className={styles.popHead}>
        <span>{t("pill.calls_title")}</span>
        <span className={styles.count}>{calls.length}</span>
      </div>
      <ul className={styles.trackList}>
        {calls.map((call) => (
          <CallRow key={call.id} call={call} now={now} />
        ))}
      </ul>
    </AnchoredPopover>
  );
};

export interface TracksProps {
  readonly tabId: string;
  readonly jobs: readonly Job[];
  readonly calls: readonly SubCall[];
  readonly parent: { readonly id: string; readonly role: string } | null;
}

export const hasTracks = ({ jobs, calls, parent }: Omit<TracksProps, "tabId">): boolean =>
  jobs.length > 0 || calls.length > 0 || parent !== null;

export const Tracks = ({ tabId, jobs, calls, parent }: TracksProps) => {
  const { t } = useWords(SESSION_WORDS);
  const navigate = useNavigation();
  return (
    <>
      {parent === null ? null : (
        <button
          type="button"
          className={styles.pill}
          data-track="parent"
          onClick={() => navigate({ view: "session", session_id: parent.id })}
        >
          {t("own.parent")} · {parent.role}
        </button>
      )}
      {jobs.length === 0 ? null : <JobPill tabId={tabId} jobs={jobs} />}
      {calls.length === 0 ? null : <CallPill tabId={tabId} calls={calls} />}
    </>
  );
};
