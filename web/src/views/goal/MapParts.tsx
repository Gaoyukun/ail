import { useWords } from "../../i18n/index.ts";
import styles from "./goal.module.css";
import { LOOKS } from "./graph.ts";
import type { Look, ReportBadge } from "./graph.ts";
import { GOAL_WORDS } from "./words.ts";

const CIRCLE = "M1.5 6a4.5 4.5 0 1 0 9 0a4.5 4.5 0 1 0 -9 0";

const ICONS: Readonly<Record<Look, { readonly path: string; readonly filled: boolean }>> = Object.freeze({
  draft: { path: CIRCLE, filled: false },
  held: { path: "M4 2v8M8 2v8", filled: false },
  waiting: { path: "M2.5 1.5h7L2.5 10.5h7Z", filled: false },
  ready: { path: "M3 1.5L10 6L3 10.5Z", filled: false },
  going: { path: CIRCLE, filled: true },
  stopped: { path: "M2.5 2.5l7 7M9.5 2.5l-7 7", filled: false },
  completed: { path: "M2 6.5l2.8 2.8L10 3", filled: false },
  dropped: { path: "M2 6h8", filled: false },
});

export const LookIcon = ({ look }: { readonly look: Look }) => (
  <svg className={styles.icon} data-look={look} data-filled={ICONS[look].filled ? "true" : "false"} viewBox="0 0 12 12" width="12" height="12" aria-hidden="true">
    <path d={ICONS[look].path} />
  </svg>
);

const LegendLine = ({ kind }: { readonly kind: "depends_on" | "basis" | "replaces" | "contains" }) => (
  <svg className={styles.legendLine} data-edge-kind={kind} viewBox="0 0 22 8" width="22" height="8" aria-hidden="true">
    <path d="M1 4h17" />
    {kind === "depends_on" ? <polygon points="17,1 21,4 17,7" /> : null}
  </svg>
);

export const MapLegend = () => {
  const { t } = useWords(GOAL_WORDS);
  return (
    <div className={styles.legend} data-legend="">
      <ul className={styles.legendRow}>
        {LOOKS.map((look) => (
          <li key={look} className={styles.legendLook} data-look={look}>
            <LookIcon look={look} />
            {t(`look.${look}`)}
          </li>
        ))}
        <li>
          <span className={styles.legendAsking} aria-hidden="true">
            ?
          </span>
          {t("goal.asking")}
        </li>
      </ul>
      <ul className={styles.legendRow}>
        <li>
          <LegendLine kind="depends_on" />
          {t("legend.depends_on")}
        </li>
        <li>
          <LegendLine kind="basis" />
          {t("legend.basis")}
        </li>
        <li>
          <LegendLine kind="replaces" />
          {t("legend.replaces")}
        </li>
        <li>
          <LegendLine kind="contains" />
          {t("legend.contains")}
        </li>
      </ul>
    </div>
  );
};

export const Badges = ({ badge }: { readonly badge: ReportBadge }) => {
  const { t } = useWords(GOAL_WORDS);
  if (!badge.review && !badge.presentation) {
    return null;
  }
  return (
    <span className={styles.badges}>
      {badge.review ? (
        <span className={styles.badge} data-badge="review">
          -R
        </span>
      ) : null}
      {badge.presentation ? (
        <span className={styles.badge} data-badge="presentation">
          -P
        </span>
      ) : null}
      {badge.waiting ? <span className={styles.dot} data-badge="waiting" role="img" aria-label={t("goal.badge_waiting")} /> : null}
    </span>
  );
};
