import { useWorld } from "@ail/ui-sdk";
import type { Session, WorldSnapshot } from "@ail/ui-sdk";
import { useCallback, useMemo, useRef, useState } from "react";
import type { ReactNode } from "react";
import { useWords } from "../i18n/index.ts";
import { useDeskCommands, useTimeSetting } from "../runtime/react.tsx";
import type { TimeSetting } from "../runtime/react.tsx";
import { useRead } from "../runtime/reads.tsx";
import type { GoalDetail, Job, NodeSession, ReportSummary, Workflow } from "../runtime/reads.tsx";
import { useDraft, useHarnessAliases } from "../runtime/views.tsx";
import { ControlOnly } from "./ControlOnly.tsx";
import { ErrorAlert } from "./ErrorAlert.tsx";
import { ConfirmDialog, Popover } from "./overlays.tsx";
import { mountRef, useNavigation, useTabOverlayState } from "./primitives.ts";
import { formatClock, formatShort } from "./RelativeTime.tsx";
import { runningJobSessions } from "./tone.ts";
import {
  BACKGROUND_FOLD,
  CARD_MARKS,
  backgroundId,
  backgroundOf,
  backgroundTone,
  cardTone,
  errorText,
  flowSteps,
  liveSession,
  nodeSessions,
  sendBody,
  statusLine,
  triggerOf,
  workflowControls,
} from "./workflow.ts";
import type { Background, FlowStep, LineHead, StatusLine } from "./workflow.ts";
import styles from "./workflow.module.css";
import { CARD_WORDS, fill } from "./workflow-words.ts";

type CardKey = keyof (typeof CARD_WORDS)["zh"];

type Say = (key: CardKey) => string;

const NO_INPUT = Object.freeze({ params: {}, query: {}, body: null });

const selectJobs = (world: WorldSnapshot): readonly Job[] => world.jobs;

const selectSessions = (world: WorldSnapshot): readonly Session[] => world.sessions;

const selectReports = (world: WorldSnapshot): readonly ReportSummary[] => world.reports;

interface Runner {
  readonly busy: boolean;
  readonly failure: unknown;
  readonly run: (action: () => Promise<unknown>) => Promise<boolean>;
}

export const useRunner = (): Runner => {
  const [busy, setBusy] = useState(false);
  const [failure, setFailure] = useState<unknown>(null);
  const run = async (action: () => Promise<unknown>): Promise<boolean> => {
    setBusy(true);
    setFailure(null);
    try {
      await action();
      return true;
    } catch (error) {
      setFailure(error);
      return false;
    } finally {
      setBusy(false);
    }
  };
  return { busy, failure, run };
};

export interface ReasonPopoverProps {
  readonly tabId: string;
  readonly write: string;
  readonly label: string;
  readonly title: string;
  readonly field: string;
  readonly danger: boolean;
  readonly submit: (text: string) => Promise<unknown>;
}

export const ReasonPopover = ({ tabId, write, label, title, field, danger, submit }: ReasonPopoverProps) => {
  const { t } = useWords(CARD_WORDS);
  const [open, setOpen] = useTabOverlayState(tabId);
  const [text, setText] = useState("");
  const byPointer = useRef(false);
  const runner = useRunner();
  const send = async (): Promise<void> => {
    if (await runner.run(() => submit(text.trim()))) {
      setText("");
      setOpen(false);
    }
  };
  return (
    <Popover
      open={open}
      onOpenChange={setOpen}
      align="end"
      onOpenAutoFocus={(event) => {
        if (byPointer.current) {
          event.preventDefault();
        }
      }}
      trigger={
        <button
          type="button"
          className={danger ? styles.danger : undefined}
          title={title}
          data-write={write}
          onPointerDown={() => {
            byPointer.current = true;
          }}
          onKeyDown={() => {
            byPointer.current = false;
          }}
        >
          {label}
        </button>
      }
    >
      <form
        className={styles.opForm}
        data-op-form={write}
        onSubmit={(event) => {
          event.preventDefault();
          void send();
        }}
      >
        <textarea aria-label={field} placeholder={field} value={text} onChange={(event) => setText(event.currentTarget.value)} />
        {runner.failure === null ? null : <ErrorAlert error={runner.failure} />}
        <button type="submit" data-variant="primary" disabled={runner.busy || text.trim() === ""}>
          {runner.busy ? t("ops.busy") : t("ops.submit")}
        </button>
      </form>
    </Popover>
  );
};

const headText = (head: LineHead, t: Say, time: TimeSetting): string => {
  switch (head.kind) {
    case "talking":
      return fill(t("line.talking"), { role: head.role });
    case "fault":
      return fill(t("line.fault"), { kind: t(`fault.${head.fault}`) });
    case "quota":
      return fill(t("line.quota"), { at: formatClock(head.at, time) });
    case "wake":
      return fill(t("line.wake"), { at: formatClock(head.at, time) });
    case "queue":
      return fill(t("line.queue"), { harness: head.harness });
    case "running":
      return fill(t("line.running"), { roles: head.roles.join(t("line.sep")) });
    default:
      return t(`line.${head.kind}`);
  }
};

const StatusText = ({ status }: { readonly status: StatusLine }) => {
  const { t } = useWords(CARD_WORDS);
  const time = useTimeSetting();
  const head = headText(status.head, t, time);
  const said = status.rest === null ? null : errorText(status.rest);
  const code = said?.code ?? undefined;
  if (status.mark !== null) {
    return (
      <p className={styles.headline} data-line={status.head.kind}>
        <span className={styles.pill} data-mark={status.mark}>
          {head}
        </span>
        {said === null ? null : (
          <span className={styles.said} title={code}>
            {said.message}
          </span>
        )}
      </p>
    );
  }
  const text = said === null ? head : status.head.kind === "failed" ? said.message : fill(t("line.join"), { head, rest: said.message });
  return (
    <p className={styles.headline} data-line={status.head.kind} title={code}>
      {text}
    </p>
  );
};

const Ring = ({ label }: { readonly label: string }) => (
  <span className={styles.ring} role="img" aria-label={label} title={label}>
    <svg viewBox="0 0 16 16" width="12" height="12" fill="none" aria-hidden="true">
      <circle className={styles.ringTrack} cx="8" cy="8" r="5.75" strokeWidth="1.8" />
      <path className={styles.ringArc} d="M8 2.25 A5.75 5.75 0 0 1 13.75 8" strokeWidth="1.9" strokeLinecap="round" />
    </svg>
  </span>
);

const Handback = ({ tabId, session }: { readonly tabId: string; readonly session: NodeSession }) => {
  const { t } = useWords(CARD_WORDS);
  const commands = useDeskCommands();
  const [ask, setAsk] = useTabOverlayState(tabId);
  const runner = useRunner();
  return (
    <span className={styles.handback}>
      <button
        type="button"
        className={styles.handbackButton}
        data-write="session.handback"
        title={fill(t("handback.title"), { role: session.role })}
        disabled={runner.busy}
        onClick={() => setAsk(true)}
      >
        {runner.busy ? t("handback.busy") : t("handback.button")}
      </button>
      {runner.failure === null ? null : <ErrorAlert error={runner.failure} />}
      <ConfirmDialog
        open={ask}
        title={t("handback.button")}
        message={fill(t("handback.ask"), { role: session.role })}
        confirmLabel={t("handback.button")}
        onConfirm={() => {
          setAsk(false);
          void runner.run(() => commands.handbackSession({ params: { id: session.id }, query: {}, body: null }));
        }}
        onCancel={() => setAsk(false)}
      />
    </span>
  );
};

const BackgroundDetail = ({ item }: { readonly item: Background }) => {
  const { t } = useWords(CARD_WORDS);
  const time = useTimeSetting();
  const navigate = useNavigation();
  const rows: readonly (readonly [string, ReactNode])[] =
    item.kind === "job"
      ? [
          [t("bg.kind"), t("bg.job")],
          [t("bg.status"), `${t(`bg.job.${item.job.state}`)}${item.job.exit_code === null ? "" : ` · ${item.job.exit_code}`}`],
          [t("bg.machine"), item.job.client],
          [t("bg.content"), <code key="command">{item.job.command}</code>],
          [t("bg.started"), formatShort(item.job.started_at ?? item.job.created_at, time)],
        ]
      : [
          [t("bg.kind"), t("bg.session")],
          [t("bg.status"), t(`bg.session.${item.session.status}`)],
          [t("bg.machine"), item.session.client],
          [t("bg.content"), item.session.role],
          [t("bg.started"), formatShort(item.session.created_at, time)],
        ];
  return (
    <div className={styles.bgDetail} data-background-detail={backgroundId(item)}>
      <dl>
        {rows.map(([label, value]) => (
          <div key={label}>
            <dt>{label}</dt>
            <dd>{value}</dd>
          </div>
        ))}
      </dl>
      {item.kind === "job" ? (
        <button type="button" className={styles.link} data-job-log={item.job.id} onClick={() => navigate({ view: "job", job_id: item.job.id })}>
          {t("bg.log")}
        </button>
      ) : (
        <button
          type="button"
          className={styles.link}
          data-session-link={item.session.id}
          onClick={() => navigate({ view: "session", session_id: item.session.id })}
        >
          {t("bg.open_session")}
        </button>
      )}
    </div>
  );
};

const Pill = ({ item, open, onToggle }: { readonly item: Background; readonly open: boolean; readonly onToggle: () => void }) => {
  const { t } = useWords(CARD_WORDS);
  return (
    <button
      type="button"
      className={styles.bg}
      data-tone={backgroundTone(item)}
      data-background={backgroundId(item)}
      aria-pressed={open}
      title={t("bg.details")}
      onClick={onToggle}
    >
      <span className={styles.bgGlyph} aria-hidden="true">
        {item.kind === "job" ? "$" : "↳"}
      </span>
      <span className={styles.bgName}>{item.kind === "job" ? item.job.command : item.session.role}</span>
      <span className={styles.bgStatus}>{item.kind === "job" ? t(`bg.job.${item.job.state}`) : t(`bg.session.${item.session.status}`)}</span>
    </button>
  );
};

const BackgroundStrip = ({ items }: { readonly items: readonly Background[] }) => {
  const { t } = useWords(CARD_WORDS);
  const [all, setAll] = useState(false);
  const [openId, setOpenId] = useState<string | null>(null);
  const shown = all ? items : items.slice(0, BACKGROUND_FOLD);
  const opened = items.find((item) => backgroundId(item) === openId) ?? null;
  return (
    <div className={styles.bgStrip} role="group" aria-label={t("bg.label")}>
      {shown.map((item) => (
        <Pill
          key={backgroundId(item)}
          item={item}
          open={openId === backgroundId(item)}
          onToggle={() => setOpenId(openId === backgroundId(item) ? null : backgroundId(item))}
        />
      ))}
      {items.length > BACKGROUND_FOLD ? (
        <button type="button" className={styles.bgMore} data-background-more="" onClick={() => setAll(!all)}>
          {all ? t("bg.less") : fill(t("bg.more"), { n: String(items.length - BACKGROUND_FOLD) })}
        </button>
      ) : null}
      {opened === null ? null : <BackgroundDetail item={opened} />}
    </div>
  );
};

const FlowRole = ({ tabId, step, items }: { readonly tabId: string; readonly step: FlowStep; readonly items: readonly Background[] }) => {
  const { t } = useWords(CARD_WORDS);
  const navigate = useNavigation();
  const harnesses = useHarnessAliases();
  const { session } = step;
  return (
    <li
      className={styles.role}
      data-flow-role={session.id}
      data-state={step.state}
      data-current={step.current ? "true" : "false"}
      title={fill(t("card.where"), { harness: session.harness, client: session.client })}
    >
      <button
        type="button"
        className={styles.roleName}
        title={fill(t("card.open_session"), { role: session.role })}
        onClick={() => navigate({ view: "session", session_id: session.id })}
      >
        {step.current ? `● ${session.role}` : session.role}
      </button>
      <span className={styles.roleState}>
        {step.inTurn ? <Ring label={t("flow.in_turn")} /> : null}
        {t(`flow.${step.state}`)}
      </span>
      {items.length === 0 ? null : <BackgroundStrip items={items} />}
      <span className={styles.roleHarness} data-harness={session.harness}>
        {harnesses[session.harness] ?? session.harness}
      </span>
      {step.state === "talk" ? (
        <ControlOnly>
          <Handback tabId={tabId} session={session} />
        </ControlOnly>
      ) : null}
    </li>
  );
};

const Flow = ({ tabId, workflow }: { readonly tabId: string; readonly workflow: Workflow }) => {
  const { t } = useWords(CARD_WORDS);
  const jobs = useWorld(selectJobs);
  const sessions = useWorld(selectSessions);
  const steps = flowSteps(workflow, runningJobSessions(jobs));
  if (steps.length === 0) {
    return null;
  }
  return (
    <ol className={styles.flow} aria-label={t("card.steps")}>
      {steps.flatMap((step, index) => [
        index === 0 ? null : (
          <li key={`${step.session.id}:arrow`} className={styles.arrow} aria-hidden="true">
            →
          </li>
        ),
        <FlowRole key={step.session.id} tabId={tabId} step={step} items={backgroundOf(step.session.id, jobs, sessions)} />,
      ])}
    </ol>
  );
};

const Reply = ({ workflow }: { readonly workflow: Workflow }) => {
  const { t } = useWords(CARD_WORDS);
  const commands = useDeskCommands();
  const draft = useDraft(`workflow:${workflow.id}`);
  const [sending, setSending] = useState(false);
  const [failure, setFailure] = useState<unknown>(null);
  const [queued, setQueued] = useState<string | null>(null);
  const role = liveSession(workflow)?.role ?? nodeSessions(workflow).at(-1)?.role ?? workflow.title;
  const send = async (): Promise<void> => {
    const built = sendBody(draft.current());
    if (!built.ok || sending) {
      return;
    }
    setSending(true);
    setFailure(null);
    setQueued(null);
    try {
      const receipt = await commands.sendToWorkflow({ params: { id: workflow.id }, query: {}, body: built.body });
      draft.remove();
      setQueued(receipt.target_node_id);
    } catch (error) {
      setFailure(error);
    } finally {
      setSending(false);
    }
  };
  const label = fill(t("reply.to"), { role });
  return (
    <div className={styles.reply}>
      <textarea
        aria-label={label}
        placeholder={fill(t("reply.placeholder"), { role })}
        value={draft.text}
        readOnly={sending}
        data-field="workflow.reply"
        onChange={(event) => draft.set(event.currentTarget.value)}
        onKeyDown={(event) => {
          if (event.key === "Enter" && event.ctrlKey) {
            event.preventDefault();
            void send();
          }
        }}
      />
      <button type="button" data-variant="primary" data-write="workflow.send" disabled={sending || draft.text.trim() === ""} onClick={() => void send()}>
        {sending ? t("reply.sending") : t("reply.send")}
      </button>
      {queued === null ? null : (
        <p className={styles.note} role="status">
          {fill(t("reply.queued"), { node: queued })}
        </p>
      )}
      {failure === null ? null : <ErrorAlert error={failure} />}
    </div>
  );
};

const SessionLinks = ({ sessions }: { readonly sessions: readonly NodeSession[] }) => {
  const navigate = useNavigation();
  return (
    <ul className={styles.sessions}>
      {sessions.map((session) => (
        <li key={session.id}>
          <button type="button" className={styles.link} data-session-link={session.id} onClick={() => navigate({ view: "session", session_id: session.id })}>
            {session.role} · {session.status}
            {session.task_state === null ? "" : ` · ${session.task_state}`}
          </button>
        </li>
      ))}
    </ul>
  );
};

const Chain = ({ workflow }: { readonly workflow: Workflow }) => {
  const { t } = useWords(CARD_WORDS);
  const catalog = useRead("Catalog", NO_INPUT);
  if (catalog.status === "loading") {
    return <p className={styles.note}>{t("card.chain_loading")}</p>;
  }
  if (catalog.status === "error") {
    return <ErrorAlert error={catalog.error} />;
  }
  const chain = catalog.data.workflows.find((item) => item.ref === workflow.template)?.chain ?? null;
  const sessions = nodeSessions(workflow);
  const nodes = new Set((chain ?? []).map((step) => step.node));
  const others = sessions.filter((session) => session.node_id === null || !nodes.has(session.node_id));
  return (
    <section className={styles.chain} aria-label={t("card.chain")} data-chain={workflow.template}>
      <h4 className={styles.detailTitle}>{t("card.chain")}</h4>
      {chain === null ? <p className={styles.note}>{t("card.chain_unknown")}</p> : null}
      <ol className={styles.chainSteps}>
        {(chain ?? []).map((step) => {
          const mine = sessions.filter((session) => session.node_id === step.node);
          return (
            <li key={step.node} data-chain-node={step.node} data-sessions={mine.length}>
              <span className={styles.chainHead}>
                <code>{step.node}</code> · {step.role}
                {step.rollback_to === null ? "" : ` · ${fill(t("card.rollback"), { node: step.rollback_to })}`}
                {step.max_rounds === null ? "" : ` · ${fill(t("card.max_rounds"), { n: String(step.max_rounds) })}`}
              </span>
              {mine.length === 0 ? null : <SessionLinks sessions={mine} />}
            </li>
          );
        })}
      </ol>
      {others.length === 0 ? null : (
        <>
          <span className={styles.note}>{t("card.other_sessions")}</span>
          <SessionLinks sessions={others} />
        </>
      )}
      {sessions.length === 0 ? <p className={styles.note}>{t("card.no_sessions")}</p> : null}
    </section>
  );
};

const Reports = ({ workflowId }: { readonly workflowId: string }) => {
  const { t } = useWords(CARD_WORDS);
  const navigate = useNavigation();
  const reports = useWorld(selectReports).filter((report) => report.workflow_id === workflowId);
  if (reports.length === 0) {
    return null;
  }
  return (
    <section className={styles.chain} aria-label={t("card.reports")} data-workflow-reports="">
      <h4 className={styles.detailTitle}>{t("card.reports")}</h4>
      <ul className={styles.sessions}>
        {reports.map((report) => (
          <li key={report.id}>
            <button type="button" className={styles.link} data-report-link={report.id} onClick={() => navigate({ view: "report", report_id: report.id })}>
              {report.kind === "review" ? "-R" : "-P"} {report.latest?.title ?? report.name}
              {report.waiting ? ` · ${t("card.waiting")}` : ""}
            </button>
          </li>
        ))}
      </ul>
    </section>
  );
};

const GoalFacts = ({ workflow }: { readonly workflow: Workflow }) => {
  const { t } = useWords(CARD_WORDS);
  return (
    <p className={styles.meta} data-workflow-facts="">
      {workflow.fault === null ? null : (
        <span data-fault={workflow.fault.kind}>
          {t("card.fault")}{" "}
          {workflow.fault.reason === null
            ? t(`fault.${workflow.fault.kind}`)
            : fill(t("line.join"), { head: t(`fault.${workflow.fault.kind}`), rest: workflow.fault.reason })}
          {" · "}
        </span>
      )}
      <span data-closing-state={workflow.closing_state}>
        {t("card.closing")} {t(`card.closing.${workflow.closing_state}`)}
      </span>
      {" · "}
      <span data-verified={workflow.verified ? "true" : "false"}>{t(workflow.verified ? "card.verified" : "card.unverified")}</span>
    </p>
  );
};

const Detail = ({ goal, workflow, variant }: { readonly goal: GoalDetail; readonly workflow: Workflow; readonly variant: CardVariant }) => {
  const { t } = useWords(CARD_WORDS);
  const time = useTimeSetting();
  const controls = workflowControls(goal, workflow);
  return (
    <div className={styles.detail} data-workflow-detail={workflow.id}>
      <p className={styles.meta}>
        <code>{workflow.id}</code> · {fill(t("card.started"), { at: formatShort(workflow.created_at, time) })}
        {workflow.finished_at === null ? "" : ` · ${fill(t("card.ended"), { at: formatShort(workflow.finished_at, time) })}`}
        {workflow.verified_commit === null ? null : (
          <>
            {" · "}
            {t("card.commit")} <code>{workflow.verified_commit}</code>
          </>
        )}
      </p>
      {variant === "goal" ? <GoalFacts workflow={workflow} /> : null}
      {variant === "goal" ? <Chain workflow={workflow} /> : null}
      {variant === "goal" ? <Reports workflowId={workflow.id} /> : null}
      {controls.send ? (
        <ControlOnly>
          <Reply workflow={workflow} />
        </ControlOnly>
      ) : null}
    </div>
  );
};

const CardOps = ({
  tabId,
  goal,
  workflow,
  variant,
  runner,
}: {
  readonly tabId: string;
  readonly goal: GoalDetail;
  readonly workflow: Workflow;
  readonly variant: CardVariant;
  readonly runner: Runner;
}) => {
  const { t } = useWords(CARD_WORDS);
  const commands = useDeskCommands();
  const [ask, setAsk] = useTabOverlayState(tabId);
  const controls = workflowControls(goal, workflow);
  const target = { params: { id: workflow.id }, query: {}, body: null };
  const command = (write: string, label: CardKey, title: CardKey, action: () => Promise<unknown>) => (
    <button
      type="button"
      data-write={write}
      title={t(title)}
      disabled={runner.busy}
      onClick={() => {
        void runner.run(action);
      }}
    >
      {t(label)}
    </button>
  );
  return (
    <>
      {variant === "goal" && controls.verify
        ? command("workflow.verify", "ops.verify", "ops.verify_title", () => commands.verifyWorkflow(target))
        : null}
      {controls.retryClosing
        ? command("workflow.retry_closing", "ops.retry_closing", "ops.retry_closing_title", () => commands.retryClosing(target))
        : null}
      {controls.retryHandoff
        ? command("workflow.retry_handoff", "ops.retry_handoff", "ops.retry_handoff_title", () => commands.retryHandoff(target))
        : null}
      {controls.clearFault ? command("workflow.clear_fault", "ops.clear_fault", "ops.clear_fault_title", () => commands.clearFault(target)) : null}
      {controls.replace ? (
        <>
          <button type="button" data-write="workflow.replace" title={t("ops.replace_title")} disabled={runner.busy} onClick={() => setAsk(true)}>
            {t("ops.replace")}
          </button>
          <ConfirmDialog
            open={ask}
            title={t("ops.replace")}
            message={fill(t("ops.replace_ask"), { title: workflow.title })}
            confirmLabel={t("ops.replace")}
            onConfirm={() => {
              setAsk(false);
              void runner.run(() => commands.replaceWorkflow({ params: { id: workflow.id }, query: {}, body: {} }));
            }}
            onCancel={() => setAsk(false)}
          />
        </>
      ) : null}
      {controls.terminate ? (
        <ReasonPopover
          tabId={tabId}
          write="workflow.terminate"
          label={t("ops.terminate")}
          title={t("ops.terminate_title")}
          field={t("ops.reason")}
          danger
          submit={(reason) => commands.terminateWorkflow({ params: { id: workflow.id }, query: {}, body: { reason } })}
        />
      ) : null}
    </>
  );
};

export type CardVariant = "board" | "goal";

export interface WorkflowCardProps {
  readonly tabId: string;
  readonly goal: GoalDetail;
  readonly workflow: Workflow;
  readonly variant: CardVariant;
  readonly selected?: boolean;
}

export const WorkflowCard = ({ tabId, goal, workflow, variant, selected = false }: WorkflowCardProps) => {
  const { t } = useWords(CARD_WORDS);
  const navigate = useNavigation();
  const jobs = useWorld(selectJobs);
  const sessions = useWorld(selectSessions);
  const [open, setOpen] = useState(selected);
  const runner = useRunner();
  const running = useMemo(() => runningJobSessions(jobs), [jobs]);
  const byId = useMemo(() => new Map(sessions.map((session) => [session.id, session])), [sessions]);
  const scrollTo = useCallback(
    mountRef<HTMLElement>((element) => {
      element.scrollIntoView({ block: "center" });
      return undefined;
    }),
    [],
  );
  const tone = cardTone(workflow, running);
  const trigger = triggerOf(workflow, goal.workflows);
  const status = statusLine(workflow, byId, running);
  const sub = [
    workflow.project,
    workflow.template,
    workflow.task_id ?? "",
    trigger === null ? "" : fill(t(`trigger.${trigger.kind}`), { title: trigger.from.title }),
  ].filter((part) => part !== "");
  const where = fill(t("card.goal_title"), { title: workflow.title });
  return (
    <article
      ref={selected ? scrollTo : undefined}
      className={styles.card}
      data-workflow-card={workflow.id}
      data-tone={tone}
      data-state={workflow.state}
      data-selected={selected ? "true" : "false"}
    >
      <div className={styles.row}>
        <span className={styles.mark} role="img" aria-label={t(`tone.${tone}`)} title={t(`tone.${tone}`)}>
          {CARD_MARKS[tone]}
        </span>
        <button type="button" className={styles.title} aria-expanded={open} onClick={() => setOpen(!open)}>
          {workflow.title}
        </button>
        <div className={styles.actions}>
          <ControlOnly>
            <CardOps tabId={tabId} goal={goal} workflow={workflow} variant={variant} runner={runner} />
          </ControlOnly>
          <button
            type="button"
            className={styles.goal}
            title={where}
            aria-label={where}
            onClick={() => navigate({ view: "goal", goal_id: goal.id, workflow_id: workflow.id })}
          >
            {t("card.goal")}
          </button>
        </div>
      </div>
      {sub.length === 0 ? null : <p className={styles.sub}>{sub.join(" · ")}</p>}
      {runner.failure === null ? null : <ErrorAlert error={runner.failure} />}
      {status === null ? null : <StatusText status={status} />}
      <Flow tabId={tabId} workflow={workflow} />
      {open ? <Detail goal={goal} workflow={workflow} variant={variant} /> : null}
    </article>
  );
};
