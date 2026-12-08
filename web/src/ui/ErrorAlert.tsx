import { describeError } from "../runtime/react.tsx";
import styles from "./alert.module.css";

export const ErrorAlert = ({ error }: { readonly error: unknown }) => {
  const { code, message } = describeError(error);
  return (
    <div role="alert" className={styles.alert} data-code={code}>
      <strong className={styles.code}>{code}</strong>
      <span>{message}</span>
    </div>
  );
};
