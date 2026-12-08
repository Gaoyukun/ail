import { useWorld } from "@ail/ui-sdk";
import type { WorldSnapshot } from "@ail/ui-sdk";
import { useState } from "react";
import { useWords } from "../../i18n/index.ts";
import { useDeskCommands } from "../../runtime/react.tsx";
import type { DeskCommands } from "../../runtime/react.tsx";
import { useRead } from "../../runtime/reads.tsx";
import { useClientAliases, useDraft, useHarnessAliases } from "../../runtime/views.tsx";
import type { QueueEvent, SessionDetail } from "../../runtime/views.tsx";
import { Chat, useSeekTurn } from "../../ui/Chat.tsx";
import { Composer } from "../../ui/Composer.tsx";
import type { ComposerSpec } from "../../ui/Composer.tsx";
import { PanelBar } from "../../ui/bar.tsx";
import type { ScopeProps } from "../../ui/contributions.ts";
import { ControlOnly } from "../../ui/ControlOnly.tsx";
import { ErrorAlert } from "../../ui/ErrorAlert.tsx";
import { createListController } from "../../ui/list-controller.ts";
import type { ListController } from "../../ui/list-controller.ts";
import { ConfirmDialog } from "../../ui/overlays.tsx";
import { useNavigation } from "../../ui/primitives.ts";
import {
  QUEUE_GROUPS,
  ROUTER_SESSION_QUERY,
  TAKE_BACK_REASON,
  canRebuild,
  canSend,
  canTake,
  dropBody,
  lastTurnFailed,
  noticeAbout,
  queueGroups,
  queuedEvents,
  routerConfigurable,
  routerMessageBody,
  takeable,
  takenDraft,
} from "./derive.ts";
import type { RouterBusy } from "./derive.ts";
import styles from "./router.module.css";
import { ROUTER_WORDS } from "./words.ts";

const selectEvents = (world: WorldSnapshot): readonly QueueEvent[] => world.events;

const DropControl = ({ event }: { readonly event: QueueEvent }) => {
  const { t } = useWords(ROUTER_WORDS);
  const commands = useDeskCommands();
  const [reason, setReason] = useState("");
  const [pending, setPending] = useState(false);
  const [error, setError] = useState<unknown>(null);
  const drop = async (): Promise<void> => {
    setPending(true);
    setError(null);
    try {
      await commands.dropEvent({ params: { id: String(event.id) }, query: {}, body: dropBody(reason) });
    } catch (failure) {
      setError(failure);
    } finally {
      setPending(false);
    }
  };
  return (
    <form
      className={styles.drop}
      data-write="router.drop"
      onSubmit={(submitted) => {
        submitted.preventDefault();
        void drop();
      }}
    >
      <input
        value={reason}
        onChange={(changed) => setReason(changed.target.value)}
        placeholder={t("router.drop_reason")}
        aria-label={t("router.drop_reason")}
        data-drop-reason={event.id}
      />
      <button type="submit" disabled={pending || reason.trim() === ""} data-drop={event.id}>
        {pending ? t("router.dropping") : t("router.drop")}
      </button>
      {error === null ? null : <ErrorAlert error={error} />}
    </form>
  );
};

const Heading = ({ event }: { readonly event: QueueEvent }) => {
  const { t } = useWords(ROUTER_WORDS);
  const about = noticeAbout(event);
  return (
    <span className={styles.eventHead}>
      #{event.id}{" "}
      {event.source === "user" ? t("router.yours") : about === null ? t("router.notice") : `${t("router.notice")}：${t("router.run")} ${about}`}
    </span>
  );
};

interface HistoryProps {
  readonly routerId: string | null;
  readonly seek: (turnId: string) => void;
}

const HistoryRow = ({ event, routerId, seek }: { readonly event: QueueEvent } & HistoryProps) => {
  const { t } = useWords(ROUTER_WORDS);
  const navigate = useNavigation();
  const consumer = event.consumed_session_id;
  const turn = event.consumed_turn_id;
  return (
    <li className={styles.historyRow} data-event={event.id} data-state={event.state}>
      <Heading event={event} />
      <p className={styles.summary}>{event.summary}</p>
      {event.state === "delivered" && consumer !== null ? (
        <button
          type="button"
          className={styles.link}
          onClick={() => (consumer === routerId && turn !== null ? seek(turn) : navigate({ view: "session", session_id: consumer }))}
          data-consumed={turn ?? ""}
        >
          {t("router.turn")}
        </button>
      ) : null}
      {event.state === "dropped" ? (
        <p className={styles.muted} data-drop-reason-shown="">
          {t("router.reason")}：{event.drop_reason}
        </p>
      ) : null}
      {event.state === "pending" ? (
        <ControlOnly>
          <DropControl event={event} />
        </ControlOnly>
      ) : null}
    </li>
  );
};

const History = ({ events, routerId, seek }: { readonly events: readonly QueueEvent[] } & HistoryProps) => {
  const { t } = useWords(ROUTER_WORDS);
  const groups = queueGroups(events);
  return (
    <details className={styles.history} data-router-history="">
      <summary>
        {t("router.history")} <span className={styles.count}>{events.length}</span>
      </summary>
      <div className={styles.historyBody}>
        {QUEUE_GROUPS.map((group) => (
          <section key={group} className={styles.group} data-queue-group={group}>
            <h3 className={styles.groupTitle}>
              {t(`router.${group}`)} <span className={styles.count}>{groups[group].length}</span>
            </h3>
            {groups[group].length === 0 ? (
              <p className={styles.muted}>{t("router.none")}</p>
            ) : (
              <ul className={styles.rows}>
                {groups[group].map((event) => (
                  <HistoryRow key={event.id} event={event} routerId={routerId} seek={seek} />
                ))}
              </ul>
            )}
          </section>
        ))}
      </div>
    </details>
  );
};

const TakeBack = ({ event, busy, onBusy }: { readonly event: QueueEvent; readonly busy: RouterBusy; readonly onBusy: (busy: RouterBusy) => void }) => {
  const { t } = useWords(ROUTER_WORDS);
  const commands = useDeskCommands();
  const draft = useDraft("router");
  const [error, setError] = useState<unknown>(null);
  const take = async (): Promise<void> => {
    onBusy({ kind: "take", event: event.id });
    setError(null);
    try {
      await commands.dropEvent({ params: { id: String(event.id) }, query: {}, body: dropBody(TAKE_BACK_REASON) });
      draft.set(takenDraft(event.summary, draft.current()));
    } catch (failure) {
      setError(failure);
    } finally {
      onBusy(null);
    }
  };
  const taking = busy !== null && busy.kind === "take" && busy.event === event.id;
  return (
    <>
      <button type="button" className={styles.take} disabled={!canTake(busy, event)} onClick={() => void take()} data-write="router.take" data-take={event.id}>
        {taking ? t("router.taking") : t("router.take")}
      </button>
      {error === null ? null : <ErrorAlert error={error} />}
    </>
  );
};

const Queue = ({ pending, busy, onBusy }: { readonly pending: readonly QueueEvent[]; readonly busy: RouterBusy; readonly onBusy: (busy: RouterBusy) => void }) => {
  const { t } = useWords(ROUTER_WORDS);
  return pending.length === 0 ? null : (
    <ul className={styles.queue} aria-label={t("router.queue")} data-router-queue="">
      {pending.map((event) => (
        <li key={event.id} className={styles.queued} data-event={event.id}>
          <Heading event={event} />
          <p className={styles.summary}>{event.summary}</p>
          <div className={styles.queuedFoot}>
            <span className={styles.muted}>{t("router.queued")}</span>
            {takeable(event) ? (
              <ControlOnly>
                <TakeBack event={event} busy={busy} onBusy={onBusy} />
              </ControlOnly>
            ) : null}
          </div>
        </li>
      ))}
    </ul>
  );
};

const routerSpec = (onBusy: (busy: RouterBusy) => void): ComposerSpec => ({
  target: "router",
  command: "router.messages",
  enabled: true,
  send: async (commands: DeskCommands, text: string) => {
    onBusy({ kind: "send" });
    try {
      return await commands.messageRouter({ params: {}, query: {}, body: routerMessageBody(text) });
    } finally {
      onBusy(null);
    }
  },
});

interface ComposerProps {
  readonly tabId: string;
  readonly session: SessionDetail | null;
  readonly busy: RouterBusy;
  readonly onBusy: (busy: RouterBusy) => void;
}

const RouterComposer = ({ tabId, session, busy, onBusy }: ComposerProps) => {
  const { t } = useWords(ROUTER_WORDS);
  const commands = useDeskCommands();
  const id = session === null ? null : { params: { id: session.id }, query: {} };
  return (
    <div className={styles.composer}>
      <Composer
        tabId={tabId}
        spec={routerSpec(onBusy)}
        session={session}
        configure={
          id !== null && session !== null && routerConfigurable(session)
            ? (configId, value) => commands.configureSession({ ...id, body: { config_id: configId, value } })
            : null
        }
        stop={id !== null && session !== null && session.open_turn !== null ? () => commands.cancelSession({ ...id, body: null }) : null}
        metadata={{}}
        blocked={!canSend(busy)}
        placeholder={t("router.placeholder")}
        label={t("router.input")}
      />
    </div>
  );
};

const RebuildControl = ({
  session,
  onError,
}: {
  readonly session: SessionDetail;
  readonly onError: (error: unknown) => void;
}) => {
  const { t } = useWords(ROUTER_WORDS);
  const commands = useDeskCommands();
  const [open, setOpen] = useState(false);
  const [pending, setPending] = useState(false);
  const rebuild = async (): Promise<void> => {
    if (pending) {
      return;
    }
    setOpen(false);
    setPending(true);
    onError(null);
    try {
      await commands.rebuildRouter({ params: {}, query: {}, body: null });
    } catch (failure) {
      onError(failure);
    } finally {
      setPending(false);
    }
  };
  return (
    <>
      <button
        type="button"
        className={styles.open}
        title={t("router.rebuild_hint")}
        disabled={pending || !canRebuild(session)}
        onClick={() => setOpen(true)}
        data-write="router.rebuild"
        data-rebuild-router=""
      >
        {pending ? t("router.rebuilding") : t("router.rebuild")}
      </button>
      <ConfirmDialog
        open={open}
        title={t("router.rebuild_title")}
        message={t("router.rebuild_confirm")}
        confirmLabel={t("router.rebuild")}
        onConfirm={() => void rebuild()}
        onCancel={() => setOpen(false)}
      />
    </>
  );
};

const Head = ({ session }: { readonly session: SessionDetail }) => {
  const { t } = useWords(ROUTER_WORDS);
  const navigate = useNavigation();
  const clients = useClientAliases();
  const harnesses = useHarnessAliases();
  const [rebuildError, setRebuildError] = useState<unknown>(null);
  const clientLabel = clients[session.client]?.trim() || session.client;
  const failed = lastTurnFailed(session);
  return (
    <>
      <PanelBar fallbackClassName={styles.headTop}>
        <span className={styles.state} data-status={session.status}>
          {t(`router.status.${session.status}`)}
        </span>
        <dl className={styles.facts}>
          <dt>{t("router.machine")}</dt>
          <dd title={session.client}>{clientLabel}</dd>
          <dt>{t("router.harness")}</dt>
          <dd title={session.harness}>{harnesses[session.harness] ?? session.harness}</dd>
        </dl>
        <span className={styles.headActions}>
          <ControlOnly>
            <RebuildControl session={session} onError={setRebuildError} />
          </ControlOnly>
          <button
            type="button"
            className={styles.open}
            onClick={() => navigate({ view: "session", session_id: session.id })}
            data-open-router=""
          >
            {t("router.open")}
          </button>
        </span>
      </PanelBar>
      {failed || rebuildError !== null ? (
        <header className={styles.head}>
          {failed ? (
            <div className={styles.banner} role="alert" data-router-failed="">
              <strong>{t("router.failed")}</strong>
              {session.error === null ? null : <pre>{session.error}</pre>}
            </div>
          ) : null}
          {rebuildError === null ? null : <ErrorAlert error={rebuildError} />}
        </header>
      ) : null}
    </>
  );
};

const RouterSession = ({ tabId, sessionId, list }: { readonly tabId: string; readonly sessionId: string; readonly list: ListController }) => {
  const { t } = useWords(ROUTER_WORDS);
  const events = useWorld(selectEvents);
  const detail = useRead("SessionGet", { params: { id: sessionId }, query: {}, body: null });
  const seekTurn = useSeekTurn(sessionId, list);
  const [busy, setBusy] = useState<RouterBusy>(null);
  if (detail.status === "loading") {
    return <p className={styles.muted}>{t("router.loading")}</p>;
  }
  if (detail.status === "error") {
    return <ErrorAlert error={detail.error} />;
  }
  const session = detail.data;
  const pending = queuedEvents(events);
  return (
    <>
      <Head session={session} />
      <History events={events} routerId={session.id} seek={(turn) => void seekTurn(turn)} />
      <Chat
        sessionId={session.id}
        tabId={tabId}
        turns={session.turns}
        inbox={session.inbox}
        contextEpoch={session.context_epoch}
        controller={list}
        {...(pending.length === 0 ? {} : { tail: <Queue pending={pending} busy={busy} onBusy={setBusy} /> })}
        dock={
          <ControlOnly>
            <RouterComposer tabId={tabId} session={session} busy={busy} onBusy={setBusy} />
          </ControlOnly>
        }
      />
    </>
  );
};

const NoRouter = ({ tabId }: { readonly tabId: string }) => {
  const { t } = useWords(ROUTER_WORDS);
  const events = useWorld(selectEvents);
  const [busy, setBusy] = useState<RouterBusy>(null);
  return (
    <>
      <PanelBar fallbackClassName={styles.headTop}>
        <span className={styles.muted}>{t("router.no_session")}</span>
      </PanelBar>
      <History events={events} routerId={null} seek={() => undefined} />
      <div className={styles.spacer}>
        <Queue pending={queuedEvents(events)} busy={busy} onBusy={setBusy} />
      </div>
      <ControlOnly>
        <RouterComposer tabId={tabId} session={null} busy={busy} onBusy={setBusy} />
      </ControlOnly>
    </>
  );
};

export const RouterPanel = ({ tabId }: ScopeProps) => {
  const sessions = useRead("SessionList", { params: {}, query: ROUTER_SESSION_QUERY, body: null });
  const [list] = useState(createListController);
  const routerId = sessions.status === "ready" ? (sessions.data.items[0]?.id ?? null) : null;
  return (
    <div className={styles.panel} data-router-panel="" data-router-session={routerId ?? ""}>
      {sessions.status === "error" ? <ErrorAlert error={sessions.error} /> : null}
      {sessions.status === "ready" && routerId === null ? <NoRouter tabId={tabId} /> : null}
      {routerId === null ? null : <RouterSession key={routerId} tabId={tabId} sessionId={routerId} list={list} />}
    </div>
  );
};
