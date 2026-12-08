import { useI18n } from "../i18n/index.ts";
import styles from "./report-badges.module.css";
import type { ReportBadge } from "./report-badges.ts";

export const ReportBadges = ({ badge }: { readonly badge: ReportBadge }) => {
  const { t } = useI18n();
  if (badge.review === 0 && badge.presentation === 0) {
    return null;
  }
  return (
    <span className={styles.badges} data-report-badges="">
      {badge.review > 0 ? (
        <span className={styles.badge} data-badge="review" title={t("badge.review_title")}>
          -R{badge.review > 1 ? ` ${badge.review}` : ""}
        </span>
      ) : null}
      {badge.presentation > 0 ? (
        <span className={styles.badge} data-badge="presentation" title={t("badge.presentation_title")}>
          -P{badge.presentation > 1 ? ` ${badge.presentation}` : ""}
        </span>
      ) : null}
      {badge.waiting > 0 ? <span className={styles.waiting} data-badge="waiting" role="img" aria-label={t("badge.waiting")} /> : null}
    </span>
  );
};
