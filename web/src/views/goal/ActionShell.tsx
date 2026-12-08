import type { ReactNode } from "react";
import { ErrorAlert } from "../../ui/ErrorAlert.tsx";
import { useRunner } from "../../ui/WorkflowCard.tsx";
import styles from "./goal.module.css";

export type Prepared = (() => Promise<unknown>) | null;

export interface ActionShellProps {
  readonly write: string;
  readonly title: string;
  readonly enabled: boolean;
  readonly error: string | null;
  readonly prepare: () => Prepared;
  readonly onDone: () => void;
  readonly children: ReactNode;
}

export const ActionShell = ({ write, title, enabled, error, prepare, onDone, children }: ActionShellProps) => {
  const runner = useRunner();
  const execute = async (): Promise<void> => {
    const action = prepare();
    if (action !== null && (await runner.run(action))) {
      onDone();
    }
  };
  return (
    <details className={styles.action} data-action={write} data-enabled={enabled ? "true" : "false"}>
      <summary>{title}</summary>
      <form
        onSubmit={(event) => {
          event.preventDefault();
          void execute();
        }}
      >
        <fieldset className={styles.form} disabled={!enabled || runner.busy}>
          {children}
          <button type="submit" data-variant="primary" data-write={write}>
            {title}
          </button>
          {error === null ? null : (
            <span role="alert" className={styles.fieldError}>
              {error}
            </span>
          )}
          {runner.failure === null ? null : <ErrorAlert error={runner.failure} />}
        </fieldset>
      </form>
    </details>
  );
};
