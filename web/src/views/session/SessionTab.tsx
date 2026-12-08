import { useState } from "react";
import { useWords } from "../../i18n/index.ts";
import { describeError, useAccessMode, useDeskCommands } from "../../runtime/react.tsx";
import { useRead, useUnarchiveGoal } from "../../runtime/reads.tsx";
import type { Job, SessionDetail, SubCall } from "../../runtime/views.tsx";
import { Chat } from "../../ui/Chat.tsx";
import { Composer } from "../../ui/Composer.tsx";
import type { ComposerSpec } from "../../ui/Composer.tsx";
import type { TabProps } from "../../ui/contributions.ts";
import { ControlOnly } from "../../ui/ControlOnly.tsx";
import { ErrorAlert } from "../../ui/ErrorAlert.tsx";
import { createListController } from "../../ui/list-controller.ts";
import { OwnershipBar, ProblemBar, hasOwnership } from "./Bars.tsx";
import { sessionEnablement } from "./derive.ts";
import type { SessionEnablement } from "./derive.ts";
import { CwdItem, HostItem, IdItem, RoleItem } from "./Meta.tsx";
import styles from "./session.module.css";
import { Tracks, hasTracks } from "./Tracks.tsx";
import { SESSION_WORDS } from "./words.ts";

const JOB_PAGE = 50;

const NO_JOBS: readonly Job[] = Object.freeze([]);

export const composerSpecOf = (
  session: SessionDetail,
  enablement: SessionEnablement,
  unarchiveGoal?: (goalId: string) => Promise<boolean>,
  formatUnarchiveFailure?: (detail: string) => string,
): ComposerSpec => {
  if (session.owner === "server") {
    return {
      target: "router",
      command: "router.messages",
      enabled: true,
      send: (commands, text) => commands.messageRouter({ params: {}, query: {}, body: { text } }),
    };
  }
  const goalId = session.goal_id;
  return {
    target: `session:${session.id}`,
    command: "session.messages",
    enabled: enablement.messages,
    send: (commands, text) => commands.sendMessage({ params: { id: session.id }, query: {}, body: { text } }),
    ...(goalId !== null && unarchiveGoal !== undefined
      ? {
          afterSend: async () => {
            try {
              await unarchiveGoal(goalId);
            } catch (failure) {
              if (formatUnarchiveFailure === undefined) {
                throw failure;
              }
              throw new Error(formatUnarchiveFailure(describeError(failure).message));
            }
          },
        }
      : {}),
  };
};

export interface SessionComposerProps {
  readonly tabId: string;
  readonly session: SessionDetail;
  readonly enablement: SessionEnablement;
  readonly spec: ComposerSpec;
  readonly blocked?: boolean;
  readonly placeholder?: string;
  readonly label?: string;
}

export const SessionComposer = ({ tabId, session, enablement, spec, blocked, placeholder, label }: SessionComposerProps) => {
  const commands = useDeskCommands();
  const { t } = useWords(SESSION_WORDS);
  const id = { params: { id: session.id }, query: {} };
  return (
    <Composer
      tabId={tabId}
      spec={spec}
      session={session}
      configure={enablement.config ? (configId, value) => commands.configureSession({ ...id, body: { config_id: configId, value } }) : null}
      stop={enablement.cancel && session.open_turn !== null ? () => commands.cancelSession({ ...id, body: null }) : null}
      metadata={{
        cwd: <CwdItem tabId={tabId} session={session} />,
        ...(session.owner === "user" ? {} : { role: <RoleItem session={session} /> }),
        host: <HostItem tabId={tabId} session={session} enablement={enablement} />,
        id: <IdItem session={session} />,
      }}
      placeholder={placeholder ?? t("composer.placeholder")}
      {...(blocked === undefined ? {} : { blocked })}
      {...(label === undefined ? {} : { label })}
    />
  );
};

interface PageProps {
  readonly tabId: string;
  readonly session: SessionDetail;
  readonly parentCall: SubCall["state"] | null;
  readonly parent: { readonly id: string; readonly role: string } | null;
}

const SessionPage = ({ tabId, session, parentCall, parent }: PageProps) => {
  const [list] = useState(createListController);
  const { t } = useWords(SESSION_WORDS);
  const accessMode = useAccessMode();
  const unarchiveGoal = useUnarchiveGoal();
  const jobs = useRead("JobList", { params: {}, query: { session_id: session.id, limit: JOB_PAGE }, body: null });
  const jobItems = jobs.status === "ready" ? jobs.data.items : NO_JOBS;
  const enablement = sessionEnablement(session, parentCall);
  const tracks = { jobs: jobItems, calls: session.sub_calls, parent };
  const ownership = hasOwnership({ session, parentCall, enablement }, accessMode);
  const showFoot = ownership || hasTracks(tracks);
  return (
    <div className={styles.page} data-session-tab={session.id}>
      <Chat
        sessionId={session.id}
        tabId={tabId}
        turns={session.turns}
        inbox={session.inbox}
        contextEpoch={session.context_epoch}
        controller={list}
        {...(showFoot
          ? {
              foot: (
                <>
                  {ownership ? <OwnershipBar session={session} parentCall={parentCall} enablement={enablement} /> : null}
                  {hasTracks(tracks) ? <Tracks tabId={tabId} {...tracks} /> : null}
                </>
              ),
            }
          : {})}
        dock={
          <>
            {jobs.status === "error" ? <ErrorAlert error={jobs.error} /> : null}
            <div className={styles.bars}>
              <ProblemBar session={session} enablement={enablement} />
            </div>
            <ControlOnly>
              <SessionComposer
                tabId={tabId}
                session={session}
                enablement={enablement}
                spec={composerSpecOf(session, enablement, unarchiveGoal, (detail) => t("composer.unarchive_failed").replace("{detail}", detail))}
              />
            </ControlOnly>
          </>
        }
      />
    </div>
  );
};

const parentCallOf = (parent: SessionDetail, childId: string): SubCall["state"] | null =>
  parent.sub_calls.find((call) => call.child_session_id === childId)?.state ?? null;

const SubSessionPage = ({ tabId, session, parentId }: { readonly tabId: string; readonly session: SessionDetail; readonly parentId: string }) => {
  const read = useRead("SessionGet", { params: { id: parentId }, query: {}, body: null });
  const parent = read.status === "ready" ? read.data : null;
  return (
    <SessionPage
      tabId={tabId}
      session={session}
      parentCall={parent === null ? null : parentCallOf(parent, session.id)}
      parent={{ id: parentId, role: parent?.role ?? parentId }}
    />
  );
};

export const SessionTab = ({ tabId, target }: TabProps<"session">) => {
  const { t } = useWords(SESSION_WORDS);
  const detail = useRead("SessionGet", { params: { id: target.session_id }, query: {}, body: null });
  if (detail.status === "loading") {
    return <p className={styles.loading}>{t("loading")}</p>;
  }
  if (detail.status === "error") {
    return <ErrorAlert error={detail.error} />;
  }
  const session = detail.data;
  return session.owner === "session" && session.parent_session_id !== null ? (
    <SubSessionPage tabId={tabId} session={session} parentId={session.parent_session_id} />
  ) : (
    <SessionPage tabId={tabId} session={session} parentCall={null} parent={null} />
  );
};
