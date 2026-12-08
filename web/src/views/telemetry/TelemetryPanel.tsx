import { useWorld } from "@ail/ui-sdk";
import type { WorldSnapshot } from "@ail/ui-sdk";
import { useState } from "react";
import type { ReactNode } from "react";
import { useWords } from "../../i18n/index.ts";
import { useRuntime } from "../../runtime/react.tsx";
import { useRead, useRefetch } from "../../runtime/reads.tsx";
import type { Goal, ReadState } from "../../runtime/reads.tsx";
import type { Session } from "../../runtime/views.tsx";
import { ErrorAlert } from "../../ui/ErrorAlert.tsx";
import { BUCKETS, DEFAULT_PANEL, DEFAULT_SPAN, SPANS, callsQuery, formatSpan, panelQuery, slowQuery, windowOf } from "./derive.ts";
import type { PanelParams } from "./derive.ts";
import { AnomaliesResult, CallsRows, DiagnoseResult, PanelResult, SlowResult, WaterfallResult } from "./results.tsx";
import styles from "./telemetry.module.css";
import { TELEMETRY_WORDS } from "./words.ts";

type SectionId = "panel" | "waterfall" | "calls" | "slow" | "anomalies" | "diagnose";

const selectGoals = (world: WorldSnapshot): readonly Goal[] => world.goals;

const selectSessions = (world: WorldSnapshot): readonly Session[] => world.sessions;

const useNow = (): (() => number) => useRuntime().clock("second").getState;

const Pending = ({ read }: { readonly read: Exclude<ReadState<unknown>, { readonly status: "ready" }> }) => {
  const { t } = useWords(TELEMETRY_WORDS);
  return read.status === "loading" ? <p className={styles.muted}>{t("telemetry.loading")}</p> : <ErrorAlert error={read.error} />;
};

const SectionFrame = ({
  id,
  open,
  onToggle,
  onRefresh,
  children,
}: {
  readonly id: SectionId;
  readonly open: boolean;
  readonly onToggle: () => void;
  readonly onRefresh: (() => void) | null;
  readonly children: ReactNode;
}) => {
  const { t } = useWords(TELEMETRY_WORDS);
  return (
    <section className={styles.section} data-telemetry-section={id} data-open={open}>
      <div className={styles.sectionHead}>
        <button type="button" className={styles.toggle} aria-expanded={open} onClick={onToggle} data-toggle={id}>
          {t(`telemetry.section.${id}`)}
        </button>
        {open && onRefresh !== null ? (
          <button type="button" onClick={onRefresh} data-refresh={id}>
            {t("telemetry.refresh")}
          </button>
        ) : null}
      </div>
      {open ? <div className={styles.body}>{children}</div> : null}
    </section>
  );
};

const Choice = ({
  label,
  value,
  options,
  onChange,
  name,
}: {
  readonly label: string;
  readonly value: string;
  readonly options: readonly (readonly [string, string])[];
  readonly onChange: (value: string) => void;
  readonly name: string;
}) => (
  <label className={styles.field}>
    <span>{label}</span>
    <select value={value} onChange={(event) => onChange(event.target.value)} data-field={name}>
      {options.map(([option, text]) => (
        <option key={option} value={option}>
          {text}
        </option>
      ))}
    </select>
  </label>
);

const SpanChoice = ({ value, onChange, name }: { readonly value: number; readonly onChange: (span: number) => void; readonly name: string }) => {
  const { t } = useWords(TELEMETRY_WORDS);
  return (
    <Choice
      label={t("telemetry.span")}
      value={String(value)}
      options={SPANS.map((span) => [String(span), formatSpan(span)] as const)}
      onChange={(span) => onChange(Number(span))}
      name={name}
    />
  );
};

const withSelected = (options: readonly (readonly [string, string])[], selected: string): readonly (readonly [string, string])[] =>
  selected === "" || options.some(([id]) => id === selected) ? options : [...options, [selected, selected] as const];

const GoalChoice = ({ value, empty, onChange, name }: { readonly value: string; readonly empty: string; readonly onChange: (goal: string) => void; readonly name: string }) => {
  const { t } = useWords(TELEMETRY_WORDS);
  const goals = useWorld(selectGoals).map((goal) => [goal.id, `${goal.title} · ${goal.id}`] as const);
  return <Choice label={t("telemetry.goal")} value={value} options={[["", empty], ...withSelected(goals, value)]} onChange={onChange} name={name} />;
};

const SessionChoice = ({ value, onChange }: { readonly value: string; readonly onChange: (session: string) => void }) => {
  const { t } = useWords(TELEMETRY_WORDS);
  const sessions = useWorld(selectSessions).map((session) => [session.id, `${session.role} · ${session.id}`] as const);
  return (
    <Choice
      label={t("telemetry.session")}
      value={value}
      options={[["", t("telemetry.pick_session")], ...withSelected(sessions, value)]}
      onChange={onChange}
      name="calls.session_id"
    />
  );
};

const panelInput = (anchor: number, params: PanelParams) => ({ params: {}, query: panelQuery(anchor, params), body: null });

const PanelView = ({ anchor, params }: { readonly anchor: number; readonly params: PanelParams }) => {
  const read = useRead("TelemetryPanel", panelInput(anchor, params));
  return read.status === "ready" ? <PanelResult data={read.data} /> : <Pending read={read} />;
};

const PanelSection = () => {
  const { t } = useWords(TELEMETRY_WORDS);
  const now = useNow();
  const refetch = useRefetch("TelemetryPanel");
  const [anchor, setAnchor] = useState<number | null>(null);
  const [params, setParams] = useState<PanelParams>(DEFAULT_PANEL);
  return (
    <SectionFrame
      id="panel"
      open={anchor !== null}
      onToggle={() => setAnchor(anchor === null ? now() : null)}
      onRefresh={() => {
        const at = now();
        setAnchor(at);
        refetch(panelInput(at, params));
      }}
    >
      {anchor === null ? null : (
        <>
          <div className={styles.form}>
            <SpanChoice value={params.span} onChange={(span) => setParams({ ...params, span })} name="panel.span" />
            <Choice
              label={t("telemetry.bucket")}
              value={String(params.bucket)}
              options={BUCKETS.map((bucket) => [String(bucket), formatSpan(bucket)] as const)}
              onChange={(bucket) => setParams({ ...params, bucket: Number(bucket) })}
              name="panel.bucket_ms"
            />
            <GoalChoice value={params.goal_id} empty={t("telemetry.all_goals")} onChange={(goal_id) => setParams({ ...params, goal_id })} name="panel.goal_id" />
          </div>
          <PanelView anchor={anchor} params={params} />
        </>
      )}
    </SectionFrame>
  );
};

const waterfallInput = (goal: string) => ({ params: { id: goal }, query: {}, body: null });

const WaterfallView = ({ goal }: { readonly goal: string }) => {
  const read = useRead("TelemetryWaterfall", waterfallInput(goal));
  return read.status === "ready" ? <WaterfallResult data={read.data} /> : <Pending read={read} />;
};

const WaterfallSection = () => {
  const { t } = useWords(TELEMETRY_WORDS);
  const refetch = useRefetch("TelemetryWaterfall");
  const [open, setOpen] = useState(false);
  const [goal, setGoal] = useState("");
  return (
    <SectionFrame id="waterfall" open={open} onToggle={() => setOpen(!open)} onRefresh={goal === "" ? null : () => refetch(waterfallInput(goal))}>
      <div className={styles.form}>
        <GoalChoice value={goal} empty={t("telemetry.pick_goal")} onChange={setGoal} name="waterfall.goal_id" />
      </div>
      {goal === "" ? null : <WaterfallView goal={goal} />}
    </SectionFrame>
  );
};

const callsInput = (session: string, cursor: number | null) => ({ params: { id: session }, query: callsQuery(cursor), body: null });

const CallsPage = ({
  session,
  cursor,
  last,
  onMore,
}: {
  readonly session: string;
  readonly cursor: number | null;
  readonly last: boolean;
  readonly onMore: (cursor: number) => void;
}) => {
  const { t } = useWords(TELEMETRY_WORDS);
  const read = useRead("TelemetryCalls", callsInput(session, cursor));
  if (read.status !== "ready") {
    return <Pending read={read} />;
  }
  const next = read.data.next_cursor;
  return (
    <>
      <CallsRows data={read.data} />
      {!last ? null : next === null ? (
        <p className={styles.muted} data-calls-end="">
          {t("telemetry.calls_end")}
        </p>
      ) : (
        <button type="button" onClick={() => onMore(next)} data-page="more-calls">
          {t("telemetry.more_calls")}
        </button>
      )}
    </>
  );
};

const CallsSection = () => {
  const refetch = useRefetch("TelemetryCalls");
  const [open, setOpen] = useState(false);
  const [session, setSession] = useState("");
  const [cursors, setCursors] = useState<readonly number[]>([]);
  const more = (cursor: number): void => setCursors([...cursors, cursor]);
  return (
    <SectionFrame
      id="calls"
      open={open}
      onToggle={() => setOpen(!open)}
      onRefresh={
        session === ""
          ? null
          : () => {
              setCursors([]);
              refetch(callsInput(session, null));
            }
      }
    >
      <div className={styles.form}>
        <SessionChoice
          value={session}
          onChange={(next) => {
            setSession(next);
            setCursors([]);
          }}
        />
      </div>
      {session === "" ? null : (
        <div className={styles.result} data-telemetry-result="calls">
          <CallsPage session={session} cursor={null} last={cursors.length === 0} onMore={more} />
          {cursors.map((cursor, index) => (
            <CallsPage key={cursor} session={session} cursor={cursor} last={index === cursors.length - 1} onMore={more} />
          ))}
        </div>
      )}
    </SectionFrame>
  );
};

const slowInput = (anchor: number, span: number) => ({ params: {}, query: slowQuery(anchor, span), body: null });

const SlowView = ({ anchor, span }: { readonly anchor: number; readonly span: number }) => {
  const read = useRead("TelemetryTopSlow", slowInput(anchor, span));
  return read.status === "ready" ? <SlowResult data={read.data} /> : <Pending read={read} />;
};

const SlowSection = () => {
  const now = useNow();
  const refetch = useRefetch("TelemetryTopSlow");
  const [anchor, setAnchor] = useState<number | null>(null);
  const [span, setSpan] = useState(DEFAULT_SPAN);
  return (
    <SectionFrame
      id="slow"
      open={anchor !== null}
      onToggle={() => setAnchor(anchor === null ? now() : null)}
      onRefresh={() => {
        const at = now();
        setAnchor(at);
        refetch(slowInput(at, span));
      }}
    >
      {anchor === null ? null : (
        <>
          <div className={styles.form}>
            <SpanChoice value={span} onChange={setSpan} name="slow.span" />
          </div>
          <SlowView anchor={anchor} span={span} />
        </>
      )}
    </SectionFrame>
  );
};

const anomaliesInput = (anchor: number, span: number) => ({ params: {}, query: windowOf(anchor, span), body: null });

const AnomaliesView = ({ anchor, span }: { readonly anchor: number; readonly span: number }) => {
  const read = useRead("TelemetryAnomalies", anomaliesInput(anchor, span));
  return read.status === "ready" ? <AnomaliesResult data={read.data} /> : <Pending read={read} />;
};

const AnomaliesSection = () => {
  const now = useNow();
  const refetch = useRefetch("TelemetryAnomalies");
  const [anchor, setAnchor] = useState<number | null>(null);
  const [span, setSpan] = useState(DEFAULT_SPAN);
  return (
    <SectionFrame
      id="anomalies"
      open={anchor !== null}
      onToggle={() => setAnchor(anchor === null ? now() : null)}
      onRefresh={() => {
        const at = now();
        setAnchor(at);
        refetch(anomaliesInput(at, span));
      }}
    >
      {anchor === null ? null : (
        <>
          <div className={styles.form}>
            <SpanChoice value={span} onChange={setSpan} name="anomalies.span" />
          </div>
          <AnomaliesView anchor={anchor} span={span} />
        </>
      )}
    </SectionFrame>
  );
};

const diagnoseInput = (target: string) => ({ params: { target }, query: {}, body: null });

const DiagnoseView = ({ target }: { readonly target: string }) => {
  const read = useRead("TelemetryDiagnose", diagnoseInput(target));
  return read.status === "ready" ? <DiagnoseResult data={read.data} /> : <Pending read={read} />;
};

const DiagnoseSection = () => {
  const { t } = useWords(TELEMETRY_WORDS);
  const refetch = useRefetch("TelemetryDiagnose");
  const [open, setOpen] = useState(false);
  const [text, setText] = useState("");
  const [target, setTarget] = useState("");
  const submit = (): void => {
    const next = text.trim();
    if (next === target) {
      refetch(diagnoseInput(target));
    } else {
      setTarget(next);
    }
  };
  return (
    <SectionFrame id="diagnose" open={open} onToggle={() => setOpen(!open)} onRefresh={target === "" ? null : () => refetch(diagnoseInput(target))}>
      <form
        className={styles.form}
        onSubmit={(submitted) => {
          submitted.preventDefault();
          submit();
        }}
        data-diagnose-form=""
      >
        <label className={styles.field}>
          <span>{t("telemetry.target")}</span>
          <input value={text} onChange={(event) => setText(event.target.value)} data-field="diagnose.target" />
        </label>
        <button type="submit" disabled={text.trim() === ""} data-diagnose="">
          {t("telemetry.diagnose")}
        </button>
      </form>
      {target === "" ? null : <DiagnoseView target={target} />}
    </SectionFrame>
  );
};

export const TelemetryPanel = () => {
  const { t } = useWords(TELEMETRY_WORDS);
  return (
    <div className={styles.panel} data-telemetry-panel="">
      <p className={styles.muted}>{t("telemetry.hint")}</p>
      <PanelSection />
      <WaterfallSection />
      <CallsSection />
      <SlowSection />
      <AnomaliesSection />
      <DiagnoseSection />
    </div>
  );
};
