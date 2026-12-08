import { useState } from "react";
import type { ReactNode } from "react";
import { useWords } from "../../i18n/index.ts";
import { useCopy, useHarnessAliases } from "../../runtime/views.tsx";
import type { SessionDetail } from "../../runtime/views.tsx";
import { AnchoredPopover } from "../../ui/anchored.tsx";
import { useClock, useNavigation, useTabOverlayState } from "../../ui/primitives.ts";
import { RelativeTime } from "../../ui/RelativeTime.tsx";
import { CommandButton } from "./Bars.tsx";
import { aliasOf, wakeCountdown } from "./derive.ts";
import type { SessionEnablement } from "./derive.ts";
import styles from "./session.module.css";
import { SESSION_WORDS } from "./words.ts";

const MetaIcon = ({ children }: { readonly children: ReactNode }) => (
  <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
    {children}
  </svg>
);

const FolderIcon = () => (
  <MetaIcon>
    <path d="M3 6h6l2 2h10v11H3z" />
  </MetaIcon>
);

const ComputerIcon = () => (
  <MetaIcon>
    <path d="M3 4h18v12H3zM8 21h8m-4-5v5" />
  </MetaIcon>
);

const IdIcon = () => (
  <MetaIcon>
    <path d="M3 5h18v14H3zM7 15a3 3 0 0 1 6 0m2-5h3m-3 4h3" />
    <circle cx="10" cy="10" r="1.4" />
  </MetaIcon>
);

const Fact = ({ name, label, children }: { readonly name: string; readonly label: string; readonly children: ReactNode }) => (
  <div className={styles.fact} data-fact={name}>
    <dt>{label}</dt>
    <dd>{children}</dd>
  </div>
);

const IconPopover = ({ tabId, label, icon, name, children }: { readonly tabId: string; readonly label: string; readonly icon: ReactNode; readonly name: string; readonly children: ReactNode }) => {
  const [open, setOpen] = useTabOverlayState(tabId);
  return (
    <AnchoredPopover
      open={open}
      onOpenChange={setOpen}
      label={label}
      trigger={
        <button type="button" className={styles.metaIcon} aria-label={label} title={label} data-meta={name}>
          {icon}
        </button>
      }
    >
      {children}
    </AnchoredPopover>
  );
};

export const CwdItem = ({ tabId, session }: { readonly tabId: string; readonly session: SessionDetail }) => {
  const { t } = useWords(SESSION_WORDS);
  return (
    <IconPopover tabId={tabId} label={t("cwd.title")} icon={<FolderIcon />} name="cwd">
      <div className={styles.metaHead}>{t("cwd.title")}</div>
      <dl className={styles.facts}>
        <Fact name={session.client} label={session.client}>
          <code>{session.cwd}</code>
        </Fact>
        {session.machines
          .filter((machine) => machine.name !== session.client)
          .map((machine) => (
            <Fact key={machine.name} name={machine.name} label={machine.name}>
              <code>{machine.cwd}</code>
            </Fact>
          ))}
      </dl>
    </IconPopover>
  );
};

const WakeIn = ({ wakeAt }: { readonly wakeAt: number }) => {
  const { t } = useWords(SESSION_WORDS);
  const left = wakeCountdown(wakeAt, useClock("second")) ?? 0;
  return <span data-wake-countdown={left}>{t("host.seconds").replace("{n}", String(left))}</span>;
};

export const HostItem = ({ tabId, session, enablement }: { readonly tabId: string; readonly session: SessionDetail; readonly enablement: SessionEnablement }) => {
  const { t } = useWords(SESSION_WORDS);
  const navigate = useNavigation();
  const harnesses = useHarnessAliases();
  const label = `${t("host.title")}：${session.client}`;
  return (
    <IconPopover tabId={tabId} label={label} icon={<ComputerIcon />} name="host">
      <div className={styles.metaHead}>
        <span title={session.harness}>{aliasOf(harnesses, session.harness)}</span>：{session.client}
      </div>
      <dl className={styles.facts} data-session-status={session.id}>
        <Fact name="status" label={t("host.status")}>
          {t(`status.${session.status}`)}
        </Fact>
        <Fact name="schedulable" label={t("host.schedulable")}>
          {session.schedulable ? t("host.yes") : t("host.no")}
        </Fact>
        <Fact name="process_alive" label={t("host.process")}>
          {session.process_alive ? t("host.alive") : t("host.gone")}
        </Fact>
        <Fact name="task_state" label={t("host.task")}>
          {session.task_state === null ? t("host.none") : t(`task.${session.task_state}`)}
        </Fact>
        <Fact name="wake_at" label={t("host.wake")}>
          {session.wake_at === null ? t("host.none") : <WakeIn wakeAt={session.wake_at} />}
        </Fact>
        <Fact name="machines" label={t("host.machines")}>
          {session.machines.length === 0 ? t("host.none") : session.machines.map((machine) => machine.name).join("、")}
        </Fact>
        <Fact name="inbox" label={t("host.inbox")}>
          {session.inbox.length === 0 ? (
            t("host.none")
          ) : (
            <ul className={styles.metaList}>
              {session.inbox.map((item) => (
                <li key={item.id} data-inbox={item.id}>
                  <code>{item.kind}</code> · {item.origin_kind}
                  {item.interrupt ? ` · ${t("host.interrupt")}` : ""} · <RelativeTime at={item.created_at} />
                </li>
              ))}
            </ul>
          )}
        </Fact>
        <Fact name="sub_calls" label={t("host.calls")}>
          {session.sub_calls.length === 0 ? (
            t("host.none")
          ) : (
            <ul className={styles.metaList}>
              {session.sub_calls.map((call) => (
                <li key={call.id} data-sub-call={call.id}>
                  <button type="button" className={styles.link} onClick={() => navigate({ view: "session", session_id: call.child_session_id })}>
                    {call.preset}
                  </button>{" "}
                  · {t(`call.${call.state}`)}
                </li>
              ))}
            </ul>
          )}
        </Fact>
      </dl>
      <div className={styles.metaActions}>
        <CommandButton session={session} command="close" enabled={enablement.close} label={t("host.close")} />
        {session.close_failed ? (
          <CommandButton
            session={session}
            command="confirm-close-failed"
            enabled={enablement["confirm-close-failed"]}
            label={t("problem.confirm")}
          />
        ) : null}
      </div>
    </IconPopover>
  );
};

export const RoleItem = ({ session }: { readonly session: SessionDetail }) => {
  const { t } = useWords(SESSION_WORDS);
  const navigate = useNavigation();
  const label = `${t("role.title")}：${session.role}`;
  const goal = session.goal_id;
  const workflow = session.workflow_id;
  const parent = session.parent_session_id;
  if (goal !== null && workflow !== null) {
    return (
      <button type="button" className={styles.metaRole} title={label} onClick={() => navigate({ view: "goal", goal_id: goal, workflow_id: workflow })} data-meta="role">
        {session.role}
      </button>
    );
  }
  if (parent !== null) {
    return (
      <button type="button" className={styles.metaRole} title={label} onClick={() => navigate({ view: "session", session_id: parent })} data-meta="role">
        {session.role}
      </button>
    );
  }
  return (
    <span className={styles.metaRole} title={label} data-meta="role">
      {session.role}
    </span>
  );
};

export const IdItem = ({ session }: { readonly session: SessionDetail }) => {
  const { t } = useWords(SESSION_WORDS);
  const copy = useCopy();
  const [copied, setCopied] = useState(false);
  const label = copied ? t("id.copied") : t("id.copy");
  return (
    <button
      type="button"
      className={styles.metaIcon}
      aria-label={label}
      title={`${label}：${session.id}`}
      onClick={() => {
        copy(session.id).then(
          () => setCopied(true),
          () => setCopied(false),
        );
      }}
      onPointerLeave={() => setCopied(false)}
      data-meta="id"
      data-copied={copied}
    >
      <IdIcon />
    </button>
  );
};
