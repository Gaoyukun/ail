import type { CSSProperties } from "react";
import { useWords } from "../../i18n/index.ts";
import { useTimeSetting } from "../../runtime/react.tsx";
import type { ReadOutput } from "../../runtime/reads.tsx";
import { useNavigation } from "../../ui/primitives.ts";
import { formatShort } from "../../ui/RelativeTime.tsx";
import {
  LEAVES,
  countEntries,
  formatDuration,
  formatSpan,
  keyed,
  leafTotal,
  maxOf,
  percent,
  place,
  presentEntries,
  rangeOf,
  sharePercent,
  stack,
} from "./derive.ts";
import type { Effort, Placement } from "./derive.ts";
import styles from "./telemetry.module.css";
import { TELEMETRY_WORDS } from "./words.ts";

type PanelData = ReadOutput<"TelemetryPanel">;
type WaterfallData = ReadOutput<"TelemetryWaterfall">;
type CallsData = ReadOutput<"TelemetryCalls">;
type SlowData = ReadOutput<"TelemetryTopSlow">;
type AnomaliesData = ReadOutput<"TelemetryAnomalies">;
type DiagnoseData = ReadOutput<"TelemetryDiagnose">;
type Point = PanelData["points"][number];
type Spike = AnomaliesData["spikes"][number];
type SlowSpan = SlowData["tools"][number];

const SLOW_GROUPS = Object.freeze(["tools", "scripts", "jobs", "queues"] as const);

const SHARE_KEYS = Object.freeze({
  active_compute_ms: "active_compute",
  async_background_ms: "async_background",
  system_queue_wait_ms: "system_queue_wait",
  human_wait_ms: "human_wait",
} as const);

const barStyle = (placement: Placement): CSSProperties =>
  ({ "--bar-left": `${placement.left}%`, "--bar-width": `${placement.width}%` }) as CSSProperties;

const useShortTime = (): ((at: number) => string) => {
  const time = useTimeSetting();
  return (at) => formatShort(at, time);
};

export const Bar = ({ width, kind }: { readonly width: number; readonly kind: string }) => (
  <span className={styles.track}>
    <span className={styles.bar} style={barStyle({ left: 0, width })} data-kind={kind} data-width={width.toFixed(1)} />
  </span>
);

const Stack = ({ effort, max }: { readonly effort: Effort; readonly max: number }) => (
  <span className={styles.stack} data-stack="">
    {stack(effort, max).map((segment) => (
      <span
        key={segment.leaf}
        className={styles.segment}
        style={barStyle({ left: 0, width: segment.width })}
        data-leaf={segment.leaf}
        data-width={segment.width.toFixed(1)}
      />
    ))}
  </span>
);

const Legend = () => {
  const { t } = useWords(TELEMETRY_WORDS);
  return (
    <p className={styles.legend}>
      {LEAVES.map((leaf) => (
        <span key={leaf} className={styles.legendItem}>
          <span className={styles.swatch} data-leaf={leaf} />
          {t(`telemetry.leaf.${leaf}`)}
        </span>
      ))}
    </p>
  );
};

const Truncated = ({ truncated }: { readonly truncated: boolean }) => {
  const { t } = useWords(TELEMETRY_WORDS);
  return truncated ? (
    <p className={styles.truncated} data-truncated="">
      {t("telemetry.truncated")}
    </p>
  ) : null;
};

const SessionLink = ({ id }: { readonly id: string }) => {
  const navigate = useNavigation();
  return (
    <button type="button" className={styles.link} onClick={() => navigate({ view: "session", session_id: id })} data-open-session={id}>
      {id}
    </button>
  );
};

const Points = ({ points, truncated }: { readonly points: readonly Point[]; readonly truncated: boolean }) => {
  const { t } = useWords(TELEMETRY_WORDS);
  const short = useShortTime();
  return (
    <details className={styles.details} data-points={points.length}>
      <summary>
        {t("telemetry.points")} {points.length}
        {truncated ? ` · ${t("telemetry.truncated")}` : ""}
      </summary>
      {points.length === 0 ? (
        <p className={styles.muted}>{t("telemetry.no_points")}</p>
      ) : (
        <ul className={styles.plain}>
          {keyed(points, (point) => `${point.at_ms}:${point.kind}:${point.session_id ?? point.workflow_id ?? point.goal_id ?? ""}`).map(
            ({ key, item }) => (
              <li key={key} className={styles.point} data-point={item.kind}>
                <span className={styles.label}>{short(item.at_ms)}</span> <code className={styles.kind}>{item.kind}</code>{" "}
                <span className={styles.id}>{item.session_id ?? item.workflow_id ?? item.goal_id ?? ""}</span>
                {item.detail === null ? null : <span className={styles.muted}> {item.detail}</span>}
              </li>
            ),
          )}
        </ul>
      )}
    </details>
  );
};

const Spikes = ({ spikes }: { readonly spikes: readonly Spike[] }) => {
  const { t } = useWords(TELEMETRY_WORDS);
  const short = useShortTime();
  const max = maxOf(spikes.flatMap((spike) => [spike.effort_ms, spike.baseline_ms]));
  return (
    <section className={styles.block} data-spikes={spikes.length}>
      <h4 className={styles.blockTitle}>
        {t("telemetry.spikes")} {spikes.length}
      </h4>
      {spikes.length === 0 ? (
        <p className={styles.muted}>{t("telemetry.none")}</p>
      ) : (
        <ol className={styles.plain}>
          {keyed(spikes, (spike) => `${spike.from_ms}:${spike.kind}`).map(({ key, item }) => (
            <li key={key} className={styles.row}>
              <span className={styles.label}>{short(item.from_ms)}</span>
              <span className={styles.pair}>
                <Bar width={percent(item.effort_ms, max)} kind={item.kind} />
                <Bar width={percent(item.baseline_ms, max)} kind="baseline" />
              </span>
              <span className={styles.value}>
                {item.kind} {formatDuration(item.effort_ms)} / {t("telemetry.baseline")} {formatDuration(item.baseline_ms)}
              </span>
            </li>
          ))}
        </ol>
      )}
    </section>
  );
};

const Counts = ({ title, counts, name }: { readonly title: string; readonly counts: Readonly<Partial<Record<string, number>>>; readonly name: string }) => {
  const { t } = useWords(TELEMETRY_WORDS);
  const entries = countEntries(counts);
  return (
    <section className={styles.block} data-counts={name}>
      <h4 className={styles.blockTitle}>{title}</h4>
      {entries.length === 0 ? (
        <p className={styles.muted}>{t("telemetry.none")}</p>
      ) : (
        <ul className={styles.chips}>
          {entries.map(([key, count]) => (
            <li key={key} className={styles.chip}>
              <code>{key}</code> {count}
            </li>
          ))}
        </ul>
      )}
    </section>
  );
};

export const PanelResult = ({ data }: { readonly data: PanelData }) => {
  const { t } = useWords(TELEMETRY_WORDS);
  const short = useShortTime();
  const max = maxOf(data.buckets.map((bucket) => leafTotal(bucket.effort)));
  const input = data.buckets.reduce((sum, bucket) => sum + bucket.tokens.input, 0);
  const output = data.buckets.reduce((sum, bucket) => sum + bucket.tokens.output, 0);
  const tpm = maxOf(data.buckets.map((bucket) => bucket.tpm.total));
  return (
    <div className={styles.result} data-telemetry-result="panel" data-as-of={data.as_of_ms}>
      <p className={styles.muted}>
        {short(data.window.from_ms)} – {short(data.window.to_ms)} · {t("telemetry.bucket")} {formatSpan(data.bucket_ms)}
        {data.goal_id === null ? "" : ` · ${data.goal_id}`}
      </p>
      <Legend />
      {data.buckets.length === 0 ? (
        <p className={styles.muted}>{t("telemetry.no_buckets")}</p>
      ) : (
        <ol className={styles.plain}>
          {data.buckets.map((bucket) => (
            <li key={bucket.from_ms} className={styles.row} data-bucket={bucket.from_ms}>
              <span className={styles.label}>{short(bucket.from_ms)}</span>
              <Stack effort={bucket.effort} max={max} />
              <span className={styles.value}>{formatDuration(leafTotal(bucket.effort))}</span>
            </li>
          ))}
        </ol>
      )}
      <p className={styles.muted} data-tokens="">
        {t("telemetry.tokens")} {input} / {output} · {t("telemetry.tpm")} {Math.round(tpm)}
      </p>
      <Points points={data.points} truncated={data.points_truncated} />
    </div>
  );
};

export const WaterfallResult = ({ data }: { readonly data: WaterfallData }) => {
  const { t } = useWords(TELEMETRY_WORDS);
  const short = useShortTime();
  const range = rangeOf(data.sessions.flatMap((session) => session.bars));
  return (
    <div className={styles.result} data-telemetry-result="waterfall" data-goal={data.goal_id}>
      {range === null ? (
        <p className={styles.muted}>{t("telemetry.no_sessions")}</p>
      ) : (
        <p className={styles.muted}>
          {short(range.start)} – {short(range.end)}
        </p>
      )}
      <ol className={styles.plain}>
        {data.sessions.map((session) => (
          <li key={session.session_id} className={styles.lane} data-lane={session.session_id}>
            <span className={styles.laneHead}>
              <SessionLink id={session.session_id} />
              {session.workflow_id === null ? null : <code className={styles.id}>{session.workflow_id}</code>}
              <span className={styles.value}>{formatDuration(leafTotal(session.effort))}</span>
            </span>
            <span className={styles.lanes}>
              {range === null
                ? null
                : keyed(session.bars, (bar) => `${bar.kind}:${bar.started_at_ms}`).map(({ key, item }) => (
                    <span
                      key={key}
                      className={styles.span}
                      style={barStyle(place(item, range))}
                      data-kind={item.kind}
                      data-inflight={item.inflight}
                      title={`${item.kind} ${formatDuration(item.ended_at_ms - item.started_at_ms)}`}
                    />
                  ))}
            </span>
          </li>
        ))}
      </ol>
      <Truncated truncated={data.truncated} />
    </div>
  );
};

export const CallsRows = ({ data }: { readonly data: CallsData }) => {
  const { t } = useWords(TELEMETRY_WORDS);
  const max = maxOf(data.items.map((call) => call.duration_ms));
  if (data.items.length === 0) {
    return <p className={styles.muted}>{t("telemetry.no_calls")}</p>;
  }
  return (
    <ol className={styles.plain} data-calls-page={data.items[0]?.seq ?? 0}>
      {data.items.map((call) => (
        <li key={call.seq} className={styles.row} data-call={call.seq} data-outcome={call.outcome}>
          <span className={styles.label}>
            #{call.seq} {call.name ?? call.kind}
          </span>
          <Bar width={percent(call.duration_ms, max)} kind={call.kind} />
          <span className={styles.value}>
            {formatDuration(call.duration_ms)}
            {call.outcome === "ok" ? "" : ` ${call.outcome}`}
          </span>
        </li>
      ))}
    </ol>
  );
};

const SlowGroup = ({ group, spans }: { readonly group: (typeof SLOW_GROUPS)[number]; readonly spans: readonly SlowSpan[] }) => {
  const { t } = useWords(TELEMETRY_WORDS);
  const max = maxOf(spans.map((span) => span.duration_ms));
  return (
    <section className={styles.block} data-slow-group={group}>
      <h4 className={styles.blockTitle}>{t(`telemetry.slow.${group}`)}</h4>
      {spans.length === 0 ? (
        <p className={styles.muted}>{t("telemetry.none")}</p>
      ) : (
        <ol className={styles.plain}>
          {spans.map((span) => (
            <li key={`${span.session_id}:${span.seq}`} className={styles.row} data-slow={`${span.session_id}:${span.seq}`}>
              <span className={styles.label}>{span.name ?? span.kind}</span>
              <Bar width={percent(span.duration_ms, max)} kind={span.kind} />
              <span className={styles.value}>
                {formatDuration(span.duration_ms)}
                {span.outcome === "ok" ? "" : ` ${span.outcome}`}
              </span>
              <span className={styles.sub}>
                <SessionLink id={span.session_id} />
              </span>
            </li>
          ))}
        </ol>
      )}
    </section>
  );
};

export const SlowResult = ({ data }: { readonly data: SlowData }) => {
  const { t } = useWords(TELEMETRY_WORDS);
  const short = useShortTime();
  const tallies = presentEntries(data.tallies);
  return (
    <div className={styles.result} data-telemetry-result="slow">
      <p className={styles.muted}>
        {short(data.window.from_ms)} – {short(data.window.to_ms)}
      </p>
      {SLOW_GROUPS.map((group) => (
        <SlowGroup key={group} group={group} spans={data[group]} />
      ))}
      <section className={styles.block} data-tallies={tallies.length}>
        <h4 className={styles.blockTitle}>{t("telemetry.tallies")}</h4>
        {tallies.length === 0 ? (
          <p className={styles.muted}>{t("telemetry.none")}</p>
        ) : (
          <table className={styles.table}>
            <thead>
              <tr>
                <th />
                <th>{t("telemetry.stages")}</th>
                <th>{t("telemetry.total")}</th>
                <th>{t("telemetry.succeeded")}</th>
                <th>{t("telemetry.failed")}</th>
                <th>{t("telemetry.cancelled")}</th>
              </tr>
            </thead>
            <tbody>
              {tallies.map(([kind, tally]) => (
                <tr key={kind}>
                  <th>{kind}</th>
                  <td>{tally.stages}</td>
                  <td>{formatDuration(tally.total_ms)}</td>
                  <td>{tally.succeeded}</td>
                  <td>{tally.failed}</td>
                  <td>{tally.cancelled}</td>
                </tr>
              ))}
            </tbody>
          </table>
        )}
      </section>
    </div>
  );
};

export const AnomaliesResult = ({ data }: { readonly data: AnomaliesData }) => {
  const { t } = useWords(TELEMETRY_WORDS);
  const short = useShortTime();
  const outcomes = presentEntries(data.outcomes).flatMap(([kind, counts]) =>
    countEntries(counts).map(([outcome, count]) => [`${kind} ${outcome}`, count] as const),
  );
  return (
    <div className={styles.result} data-telemetry-result="anomalies">
      <p className={styles.muted}>
        {short(data.window.from_ms)} – {short(data.window.to_ms)} · {t("telemetry.bucket")} {formatSpan(data.bucket_ms)}
      </p>
      <Spikes spikes={data.spikes} />
      <Counts title={t("telemetry.outcomes")} counts={Object.fromEntries(outcomes)} name="outcomes" />
      <Points points={data.points} truncated={data.points_truncated} />
    </div>
  );
};

export const DiagnoseResult = ({ data }: { readonly data: DiagnoseData }) => {
  const { t } = useWords(TELEMETRY_WORDS);
  const short = useShortTime();
  const total = leafTotal(data.effort);
  const longest = maxOf(data.bottlenecks.map((item) => item.total_ms));
  const share = data.leaf_share;
  return (
    <div className={styles.result} data-telemetry-result="diagnose" data-target={data.target.id}>
      <p className={styles.muted}>
        <code>{data.target.kind}</code> {data.target.id} · {t("telemetry.as_of")} {short(data.as_of_ms)}
      </p>
      <Legend />
      <p className={styles.row}>
        <span className={styles.label}>{t("telemetry.effort")}</span>
        <Stack effort={data.effort} max={total} />
        <span className={styles.value}>{formatDuration(total)}</span>
      </p>
      <section className={styles.block} data-leaf-share={share === null ? "none" : "some"}>
        <h4 className={styles.blockTitle}>{t("telemetry.leaf_share")}</h4>
        {share === null ? (
          <p className={styles.muted}>{t("telemetry.none")}</p>
        ) : (
          <ul className={styles.chips}>
            {LEAVES.map((leaf) => (
              <li key={leaf} className={styles.chip}>
                <span className={styles.swatch} data-leaf={leaf} />
                {t(`telemetry.leaf.${leaf}`)} {sharePercent(share[SHARE_KEYS[leaf]])}
              </li>
            ))}
          </ul>
        )}
      </section>
      <section className={styles.block} data-bottlenecks={data.bottlenecks.length}>
        <h4 className={styles.blockTitle}>{t("telemetry.bottlenecks")}</h4>
        {data.bottlenecks.length === 0 ? (
          <p className={styles.muted}>{t("telemetry.none")}</p>
        ) : (
          <ol className={styles.plain}>
            {data.bottlenecks.map((item) => (
              <li key={`${item.kind}:${item.name ?? ""}`} className={styles.row}>
                <span className={styles.label}>{item.name ?? item.kind}</span>
                <Bar width={percent(item.total_ms, longest)} kind={item.kind} />
                <span className={styles.value}>
                  {formatDuration(item.total_ms)} · {item.count} · {t("telemetry.max")} {formatDuration(item.max_ms)}
                </span>
              </li>
            ))}
          </ol>
        )}
      </section>
      <Spikes spikes={data.spikes} />
      <Counts title={t("telemetry.events")} counts={data.events} name="events" />
    </div>
  );
};
