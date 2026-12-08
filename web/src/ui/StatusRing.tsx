import styles from "./status-ring.module.css";

export const StatusRing = ({ label }: { readonly label?: string }) => (
  <span className={styles.ring} {...(label === undefined ? { "aria-hidden": true } : { role: "img", "aria-label": label })}>
    <svg viewBox="0 0 16 16" aria-hidden="true">
      <circle className={styles.track} cx="8" cy="8" r="6" />
      <path className={styles.arc} d="M8 2a6 6 0 0 1 6 6" />
    </svg>
  </span>
);
