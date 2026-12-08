import { useState } from "react";
import { useWords } from "../../i18n/index.ts";
import { useDeskCommands } from "../../runtime/react.tsx";
import type { DeskCommands } from "../../runtime/react.tsx";
import type { Session, SubCall } from "../../runtime/views.tsx";
import { ControlOnly } from "../../ui/ControlOnly.tsx";
import { ErrorAlert } from "../../ui/ErrorAlert.tsx";
import { useClock } from "../../ui/primitives.ts";
import { isTakenOver, wakeCountdown } from "./derive.ts";
import type { SessionCommand, SessionEnablement } from "./derive.ts";
import styles from "./session.module.css";
import { SESSION_WORDS } from "./words.ts";

export type ButtonCommand = Exclude<SessionCommand, "messages" | "config">;

export const runSessionCommand = (commands: DeskCommands, command: ButtonCommand, id: string): Promise<unknown> => {
  const input = { params: { id }, query: {}, body: null };
  switch (command) {
    case "cancel":
      return commands.cancelSession(input);
    case "takeover":
      return commands.takeoverSession(input);
    case "handback":
      return commands.handbackSession(input);
    case "retry":
      return commands.retrySession(input);
    case "close":
      return commands.closeSession(input);
    case "confirm-close-failed":
      return commands.confirmCloseFailed(input);
  }
};

export const CommandButton = ({
  session,
  command,
  enabled,
  label,
  className,
}: {
  readonly session: Pick<Session, "id">;
  readonly command: ButtonCommand;
  readonly enabled: boolean;
  readonly label: string;
  readonly className?: string;
}) => {
  const commands = useDeskCommands();
  const [pending, setPending] = useState(false);
  const [error, setError] = useState<unknown>(null);
  const press = async (): Promise<void> => {
    setPending(true);
    setError(null);
    try {
      await runSessionCommand(commands, command, session.id);
    } catch (failure) {
      setError(failure);
    } finally {
      setPending(false);
    }
  };
  return (
    <>
      <button
        type="button"
        className={className}
        data-write={`session.${command}`}
        data-command={command}
        disabled={!enabled || pending}
        onClick={() => void press()}
      >
        {label}
      </button>
      {error === null ? null : <ErrorAlert error={error} />}
    </>
  );
};

const QuotaWait = ({ retryAt }: { readonly retryAt: number }) => {
  const { t } = useWords(SESSION_WORDS);
  const left = wakeCountdown(retryAt, useClock("second")) ?? 0;
  return <span data-quota={left}>{t("problem.quota").replace("{n}", String(left))}</span>;
};

export interface BarsProps {
  readonly session: Session;
  readonly parentCall: SubCall["state"] | null;
  readonly enablement: SessionEnablement;
}

export const hasOwnership = ({ session, parentCall, enablement }: BarsProps, accessMode: "control" | "readonly"): boolean => {
  if (session.owner === "user") {
    return false;
  }
  return isTakenOver(session, parentCall) || (accessMode === "control" && enablement.takeover);
};

export const OwnershipBar = ({ session, parentCall, enablement }: BarsProps) => {
  const { t } = useWords(SESSION_WORDS);
  if (session.owner === "user") {
    return null;
  }
  if (isTakenOver(session, parentCall)) {
    return (
      <div className={styles.ownership} data-ownership="taken" data-taken-over="">
        <span className={styles.talking}>{t("own.talking")}</span>
        <ControlOnly>
          <CommandButton session={session} command="handback" enabled={enablement.handback} label={t("own.handback")} className={styles.pill} />
        </ControlOnly>
      </div>
    );
  }
  return enablement.takeover ? (
    <ControlOnly>
      <div className={styles.ownership} data-ownership="scheduled">
        <CommandButton session={session} command="takeover" enabled label={t("own.takeover")} className={styles.pill} />
      </div>
    </ControlOnly>
  ) : null;
};

export const ProblemBar = ({ session, enablement }: Omit<BarsProps, "parentCall">) => {
  const { t } = useWords(SESSION_WORDS);
  const failed = session.status === "failed";
  if (!failed && session.error === null && session.quota === null && !session.close_failed) {
    return null;
  }
  return (
    <div className={styles.problems}>
      {failed || session.error !== null ? (
        <div className={styles.problem} role="alert" data-problem="error">
          <div className={styles.problemHead}>
            <span>{failed ? t("problem.failed") : t("problem.error")}</span>
            {enablement.retry ? (
              <ControlOnly>
                <CommandButton session={session} command="retry" enabled label={t("problem.retry")} />
              </ControlOnly>
            ) : null}
          </div>
          {session.error === null ? null : <pre>{session.error}</pre>}
        </div>
      ) : null}
      {session.quota === null ? null : (
        <div className={styles.problem} data-problem="quota">
          <QuotaWait retryAt={session.quota.retry_at} />
        </div>
      )}
      {session.close_failed ? (
        <div className={styles.problem} role="alert" data-problem="close-failed" data-close-failed="">
          <div className={styles.problemHead}>
            <span>{t("problem.close_failed")}</span>
            <ControlOnly>
              <CommandButton
                session={session}
                command="confirm-close-failed"
                enabled={enablement["confirm-close-failed"]}
                label={t("problem.confirm")}
              />
            </ControlOnly>
          </div>
        </div>
      ) : null}
    </div>
  );
};
