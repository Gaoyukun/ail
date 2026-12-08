import { useState } from "react";
import type { KeyboardEvent } from "react";
import { useWords } from "../../i18n/index.ts";
import { useDeskCommands, useThemeResolution, useTimeSetting } from "../../runtime/react.tsx";
import { useRead } from "../../runtime/reads.tsx";
import { useCopy, useDraft } from "../../runtime/views.tsx";
import type { ReportDetail, ReportVersion } from "../../runtime/views.tsx";
import { BubbleIcon, ControlBarEnd } from "../../ui/bar.tsx";
import type { TabProps } from "../../ui/contributions.ts";
import { ControlOnly } from "../../ui/ControlOnly.tsx";
import { ErrorAlert } from "../../ui/ErrorAlert.tsx";
import { Popover } from "../../ui/overlays.tsx";
import { useNavigation, useTabOverlayState } from "../../ui/primitives.ts";
import { formatAbsolute, formatDate } from "../../ui/RelativeTime.tsx";
import {
  capitalized,
  entryName,
  feedbackBody,
  feedbackDraft,
  fill,
  repliesOf,
  reportPageUrl,
  shareBody,
  shortId,
  versionQuery,
  versionTitle,
  versionsQuery,
} from "./derive.ts";
import { ReportControls } from "./EntryMenu.tsx";
import styles from "./reports.module.css";
import { REPORT_WORDS } from "./words.ts";

const useStyleUrl = (): string | null => {
  const theme = useThemeResolution();
  return theme.kind === "active" ? theme.theme.stylesheet : null;
};

interface VersionMenuProps {
  readonly tabId: string;
  readonly detail: ReportDetail;
  readonly selected: number;
  readonly before: number | null;
  readonly onPage: (before: number | null) => void;
}

const VersionMenu = ({ tabId, detail, selected, before, onPage }: VersionMenuProps) => {
  const { t, language } = useWords(REPORT_WORDS);
  const time = useTimeSetting();
  const navigate = useNavigation();
  const [open, setOpen] = useTabOverlayState(tabId);
  const current = fill(t("reports.version"), { n: selected });
  const oldest = detail.versions[0]?.version ?? null;
  return (
    <Popover
      open={open}
      onOpenChange={setOpen}
      align="start"
      trigger={
        <button
          type="button"
          className={`${styles.small} ${styles.versionTrigger}`}
          aria-label={`${t("reports.versions.choose")} · ${current}`}
          data-version-menu={selected}
        >
          <span className={styles.versionLabel} data-width-label={fill(t("reports.version"), { n: 88 })}>
            <span>{current}</span>
          </span>
          <span aria-hidden="true">
            ▾
          </span>
        </button>
      }
    >
      <div className={styles.versionList} data-versions="">
        {before === null ? null : (
          <button type="button" className={styles.versionPage} onClick={() => onPage(null)} data-versions-page="newer">
            {t("reports.versions.newer")}
          </button>
        )}
        {detail.versions.toReversed().map((version) => (
          <button
            key={version.version}
            type="button"
            className={styles.versionOption}
            aria-current={version.version === selected ? "true" : undefined}
            data-version={version.version}
            data-state={version.state ?? "none"}
            onClick={() => {
              setOpen(false);
              navigate({ view: "report", report_id: detail.id, version: version.version });
            }}
          >
            <span>{fill(t("reports.version"), { n: version.version })}:</span>
            <span className={styles.versionOptionTitle}>{versionTitle(version.title, t("reports.untitled"))}</span>
            <time dateTime={new Date(version.at).toISOString()} title={formatAbsolute(version.at, language, time)}>
              {formatDate(version.at, time)}
            </time>
          </button>
        ))}
        {detail.has_more && oldest !== null ? (
          <button type="button" className={styles.versionPage} onClick={() => onPage(oldest)} data-versions-page="older">
            {t("reports.versions.older")}
          </button>
        ) : null}
      </div>
    </Popover>
  );
};

interface ProblemProps {
  readonly onProblem: (error: unknown) => void;
}

const ShareLink = ({ url, onProblem }: { readonly url: string } & ProblemProps) => {
  const { t } = useWords(REPORT_WORDS);
  const copy = useCopy();
  const [copied, setCopied] = useState<string | null>(null);
  const press = async (): Promise<void> => {
    try {
      await copy(url);
      setCopied(url);
    } catch (failure) {
      onProblem(failure);
    }
  };
  return (
    <div className={styles.shareLink}>
      <input
        readOnly
        value={url}
        aria-label={t("reports.share.link")}
        title={t("reports.share.link_title")}
        onFocus={(event) => event.target.select()}
        data-share-url=""
      />
      <button type="button" className={styles.small} onClick={() => void press()} data-copy-share={url}>
        {copied === url ? t("reports.share.copied") : t("reports.share.copy")}
      </button>
    </div>
  );
};

interface ShareMenuProps extends ProblemProps {
  readonly tabId: string;
  readonly detail: ReportDetail;
  readonly version: ReportVersion;
}

const ShareMenu = ({ tabId, detail, version, onProblem }: ShareMenuProps) => {
  const { t } = useWords(REPORT_WORDS);
  const commands = useDeskCommands();
  const [open, setOpen] = useTabOverlayState(tabId);
  const [pending, setPending] = useState(false);
  const { shared, url } = version.share;
  const share = async (next: boolean): Promise<void> => {
    setPending(true);
    try {
      await commands.shareReportVersion({ params: { id: detail.id, v: String(version.version) }, query: {}, body: shareBody(next) });
      setOpen(next);
    } catch (failure) {
      onProblem(failure);
    } finally {
      setPending(false);
    }
  };
  return (
    <Popover
      open={open}
      onOpenChange={(next) => {
        if (next && !shared) {
          void share(true);
          return;
        }
        setOpen(next);
      }}
      align="end"
      trigger={
        <button
          type="button"
          className={styles.small}
          title={t(detail.kind === "review" ? "reports.share.review" : "reports.share.presentation")}
          disabled={pending}
          data-write="reports.share"
          data-share-menu={version.version}
          data-shared={shared}
        >
          {t("reports.share")}
        </button>
      }
    >
      <div className={styles.sharePanel} data-share-panel={version.version}>
        {url === null ? <p className={styles.muted}>{t("reports.share.waiting")}</p> : <ShareLink url={url} onProblem={onProblem} />}
        <button
          type="button"
          className={styles.small}
          title={t("reports.share.stop_title")}
          disabled={pending || !shared}
          onClick={() => void share(false)}
          data-write="reports.share"
          data-unshare={version.version}
        >
          {t("reports.share.stop")}
        </button>
      </div>
    </Popover>
  );
};

const WorkflowPusher = ({ goalId, workflowId }: { readonly goalId: string; readonly workflowId: string }) => {
  const { t } = useWords(REPORT_WORDS);
  const navigate = useNavigation();
  const read = useRead("WorkflowGet", { params: { id: workflowId }, query: {}, body: null });
  if (read.status === "loading") {
    return null;
  }
  if (read.status === "error") {
    return <ErrorAlert error={read.error} />;
  }
  return (
    <button
      type="button"
      className={styles.pusher}
      title={t("reports.open_card")}
      data-pusher={workflowId}
      onClick={() => navigate({ view: "goal", goal_id: goalId, workflow_id: workflowId })}
    >
      {capitalized(read.data.template)}
    </button>
  );
};

const Pusher = ({ detail }: { readonly detail: ReportDetail }) =>
  detail.goal_id === null || detail.workflow_id === null ? null : <WorkflowPusher goalId={detail.goal_id} workflowId={detail.workflow_id} />;

const ToSession = ({ version }: { readonly version: ReportVersion }) => {
  const { t } = useWords(REPORT_WORDS);
  const navigate = useNavigation();
  const session = version.session;
  if (session === null) {
    return null;
  }
  const label = fill(t("reports.to_session"), { who: version.role ?? fill(t("reports.session"), { id: shortId(session) }) });
  return (
    <button
      type="button"
      className={styles.toSession}
      title={label}
      aria-label={label}
      data-to-session={session}
      onClick={() => navigate({ view: "session", session_id: session })}
    >
      <BubbleIcon />
    </button>
  );
};

const FeedbackBox = ({ reportId, version }: { readonly reportId: string; readonly version: number }) => {
  const { t } = useWords(REPORT_WORDS);
  const commands = useDeskCommands();
  const draft = useDraft(feedbackDraft(reportId, version));
  const [sending, setSending] = useState(false);
  const [error, setError] = useState<unknown>(null);
  const empty = draft.text.trim() === "";
  const send = async (): Promise<void> => {
    const text = draft.current().trim();
    if (text === "" || sending) {
      return;
    }
    setSending(true);
    setError(null);
    try {
      await commands.sendFeedback({ params: { id: reportId }, query: {}, body: feedbackBody(version, text) });
      draft.remove();
    } catch (failure) {
      setError(failure);
    } finally {
      setSending(false);
    }
  };
  const onKeyDown = (event: KeyboardEvent<HTMLTextAreaElement>): void => {
    if (event.key === "Enter" && (event.ctrlKey || event.metaKey)) {
      event.preventDefault();
      void send();
    }
  };
  return (
    <>
      <div className={styles.replyBox}>
        <textarea
          value={draft.text}
          rows={3}
          readOnly={sending}
          placeholder={fill(t("reports.replies.placeholder"), { n: version })}
          aria-label={t("reports.replies.box")}
          onChange={(event) => draft.set(event.target.value)}
          onKeyDown={onKeyDown}
          data-feedback-box={version}
        />
        <button type="button" disabled={empty || sending} onClick={() => void send()} data-write="reports.feedback">
          {sending ? t("reports.replies.sending") : t("reports.replies.send")}
        </button>
      </div>
      {error === null ? null : <ErrorAlert error={error} />}
    </>
  );
};

const Replies = ({ detail, version }: { readonly detail: ReportDetail; readonly version: ReportVersion }) => {
  const { t, language } = useWords(REPORT_WORDS);
  const time = useTimeSetting();
  const replies = repliesOf(detail.kind, version);
  return (
    <section className={styles.replies} aria-label={fill(t("reports.replies.area"), { n: version.version })} data-replies={version.version}>
      {replies.length === 0 ? (
        <p className={styles.muted}>{t("reports.replies.none")}</p>
      ) : (
        <ol className={styles.replyList}>
          {replies.map((reply) => (
            <li key={reply.key} className={styles.reply} data-reply={reply.kind}>
              <div className={styles.replyMeta}>
                <span>{t(`reports.replies.${reply.kind}`)}</span>
                {reply.at === null ? null : <span>{formatAbsolute(reply.at, language, time)}</span>}
              </div>
              {reply.text === null ? null : <p className={styles.replyText}>{reply.text}</p>}
            </li>
          ))}
        </ol>
      )}
      {detail.kind === "presentation" ? (
        <ControlOnly>
          <FeedbackBox reportId={detail.id} version={version.version} />
        </ControlOnly>
      ) : null}
    </section>
  );
};

interface ReplyState {
  readonly open: boolean;
  readonly onToggle: (open: boolean) => void;
}

const ReplyToggle = ({ detail, version, open, onToggle }: ReplyState & { readonly detail: ReportDetail; readonly version: ReportVersion }) => {
  const { t } = useWords(REPORT_WORDS);
  const count = repliesOf(detail.kind, version).length;
  const label = fill(t("reports.replies.label"), { n: count });
  return (
    <button
      type="button"
      className={styles.small}
      aria-expanded={open}
      aria-label={label}
      title={label}
      data-reply-toggle={count}
      onClick={() => onToggle(!open)}
    >
      {fill(t("reports.replies"), { n: count })}
    </button>
  );
};

interface PageProps {
  readonly tabId: string;
  readonly detail: ReportDetail;
  readonly selected: number;
  readonly before: number | null;
  readonly onPage: (before: number | null) => void;
  readonly replies: ReplyState;
}

const ReportView = ({ version, ...page }: PageProps & { readonly version: ReportVersion }) => {
  const { t, language } = useWords(REPORT_WORDS);
  const { tabId, detail, replies } = page;
  const src = reportPageUrl(version.page, language, useStyleUrl());
  const [problem, setProblem] = useState<unknown>(null);
  return (
    <div className={styles.tab} data-report-tab={detail.id} data-report-state={version.state ?? "none"} data-waiting={detail.waiting}>
      <ReportControls tabId={tabId}>
        <VersionMenu {...page} />
        <ControlOnly>
          <ShareMenu tabId={tabId} detail={detail} version={version} onProblem={setProblem} />
        </ControlOnly>
        <ReplyToggle detail={detail} version={version} {...replies} />
        <span className={styles.spacer} />
        <Pusher detail={detail} />
      </ReportControls>
      <ControlBarEnd>
        <ToSession version={version} />
      </ControlBarEnd>
      {replies.open ? <Replies detail={detail} version={version} /> : null}
      {problem === null ? null : <ErrorAlert error={problem} />}
      <iframe
        key={version.page}
        className={styles.frame}
        src={src}
        title={fill(t("reports.frame"), { name: entryName(detail), n: version.version })}
        data-report-frame={version.version}
      />
    </div>
  );
};

const NoVersion = (page: PageProps) => {
  const { t } = useWords(REPORT_WORDS);
  return (
    <div className={styles.tab} data-report-tab={page.detail.id}>
      <ReportControls tabId={page.tabId}>
        <VersionMenu {...page} />
      </ReportControls>
      <p role="alert" className={styles.empty} data-no-version={page.selected}>
        {fill(t("reports.no_version"), { name: entryName(page.detail), n: page.selected })}
      </p>
    </div>
  );
};

const VersionLoader = (page: PageProps) => {
  const { t } = useWords(REPORT_WORDS);
  const read = useRead("ReportGet", { params: { id: page.detail.id }, query: versionQuery(page.selected), body: null });
  if (read.status === "loading" || read.status === "error") {
    return (
      <>
        <ReportControls tabId={page.tabId}>
          <VersionMenu {...page} />
        </ReportControls>
        {read.status === "error" ? <ErrorAlert error={read.error} /> : <p className={styles.empty}>{t("reports.loading")}</p>}
      </>
    );
  }
  const found = read.data.versions.find((item) => item.version === page.selected);
  return found === undefined ? <NoVersion {...page} /> : <ReportView {...page} version={found} />;
};

export const ReportTab = ({ tabId, target }: TabProps<"report">) => {
  const { t } = useWords(REPORT_WORDS);
  const [before, setBefore] = useState<number | null>(null);
  const [repliesOpen, setRepliesOpen] = useState(false);
  const read = useRead("ReportGet", { params: { id: target.report_id }, query: versionsQuery(before), body: null });
  if (read.status === "loading" || read.status === "error") {
    return (
      <>
        <ReportControls tabId={tabId} />
        {read.status === "error" ? <ErrorAlert error={read.error} /> : <p className={styles.empty}>{t("reports.loading")}</p>}
      </>
    );
  }
  const detail = read.data;
  const selected = target.version ?? detail.version_count;
  const page: PageProps = {
    tabId,
    detail,
    selected,
    before,
    onPage: setBefore,
    replies: { open: repliesOpen, onToggle: setRepliesOpen },
  };
  const listed = detail.versions.find((item) => item.version === selected);
  return listed === undefined ? (
    <VersionLoader key={selected} {...page} />
  ) : (
    <ReportView key={listed.version} {...page} version={listed} />
  );
};
