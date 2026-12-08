import { useWorld } from "@ail/ui-sdk";
import type { WorldSnapshot } from "@ail/ui-sdk";
import { I18nLabel, Layout, TabSetNode } from "flexlayout-react";
import type { BorderNode, ITabRenderValues, ITabSetRenderValues, TabNode } from "flexlayout-react";
import "flexlayout-react/style/light.css";
import { useCallback, useMemo, useState } from "react";
import type { ReactNode } from "react";
import { useI18n, wordsFor } from "../i18n/index.ts";
import type { WordKey } from "../i18n/index.ts";
import {
  NEW_CHAT,
  RuntimeScope,
  chatTabId,
  formatViewHash,
  soloClassOf,
  useClassState,
  useRuntime,
  useSessionTitle,
  useTargetTitle,
  useWorkspace,
  useWorkspaceState,
} from "../runtime/react.tsx";
import type { Language, SoloClassId, ViewTarget } from "../runtime/react.tsx";
import { useOpenWindow } from "../runtime/views.tsx";
import { ErrorAlert } from "../ui/ErrorAlert.tsx";
import { ErrorBoundary } from "../ui/ErrorBoundary.tsx";
import { ControlBarContext, ControlBarEndContext, GearIcon, OpenAloneIcon, PinIcon, PlusIcon } from "../ui/bar.tsx";
import { viewOf } from "../ui/contributions.ts";
import type { ClassId } from "../ui/contributions.ts";
import { useNavigation } from "../ui/primitives.ts";
import { jobSessions, sessionDot } from "../ui/session-state.ts";
import type { SessionDot } from "../ui/session-state.ts";
import styles from "./center.module.css";
import { useRegistry } from "./registry.tsx";

const LABELS: Readonly<Record<string, WordKey>> = Object.freeze({
  [I18nLabel.Close_Tab]: "tabs.close_tab",
  [I18nLabel.Close_Tabset]: "tabs.close_tabset",
  [I18nLabel.Maximize]: "tabs.maximize",
  [I18nLabel.Restore]: "tabs.restore",
  [I18nLabel.Overflow_Menu_Tooltip]: "tabs.overflow",
  [I18nLabel.Splitter]: "tabs.splitter",
  [I18nLabel.Error_rendering_component]: "tabs.render_failed",
  [I18nLabel.Error_rendering_component_retry]: "tabs.retry",
});

const CLASS_IDS: readonly string[] = Object.freeze(["session", "review", "presentation", "goal", "bash", "job"]);

const isClassId = (id: string): id is ClassId => CLASS_IDS.includes(id);

const translator = (language: Language): ((key: string) => string) => {
  const { t } = wordsFor(language);
  return (key) => {
    const word = LABELS[key];
    return word === undefined ? key : t(word);
  };
};

const useTranslator = (): ((key: string) => string) => {
  const { language } = useI18n();
  return useMemo(() => translator(language), [language]);
};

const OpenAloneButton = ({ mark, url }: { readonly mark: string; readonly url: string }) => {
  const { t } = useI18n();
  const openWindow = useOpenWindow();
  return (
    <button
      type="button"
      className={styles.icon}
      title={t("shell.open_alone")}
      aria-label={t("shell.open_alone")}
      data-open-alone={mark}
      onClick={() => openWindow(url)}
    >
      <OpenAloneIcon />
    </button>
  );
};

const OpenAlone = ({ target }: { readonly target: ViewTarget }) => {
  const hash = formatViewHash(target);
  return <OpenAloneButton mark={hash} url={`?solo${hash}`} />;
};

const OpenEmptyAlone = ({ classId }: { readonly classId: SoloClassId }) => <OpenAloneButton mark={classId} url={`?solo=${classId}`} />;

const RowEnd = ({ classId, target }: { readonly classId: string; readonly target: ViewTarget | null }) => {
  if (target !== null) {
    return <OpenAlone target={target} />;
  }
  const solo = soloClassOf(classId);
  return solo === null ? null : <OpenEmptyAlone classId={solo} />;
};

const PluginClassName = ({ target }: { readonly target: ViewTarget }) => useTargetTitle(target) ?? target.view;

const ClassName = ({ classId, target }: { readonly classId: string; readonly target: ViewTarget | null }) => {
  const { t } = useI18n();
  if (isClassId(classId)) {
    return t(`class.${classId}`);
  }
  return target === null ? classId : <PluginClassName target={target} />;
};

const ClassTitle = ({ classId }: { readonly classId: string }) => {
  const { t } = useI18n();
  const state = useClassState(classId);
  const fresh = (state?.fresh.length ?? 0) > 0;
  return (
    <span className={styles.classTitle} data-class-tab={classId} data-fresh={fresh}>
      {fresh ? <span className={styles.fresh} role="img" aria-label={t("shell.fresh")} /> : null}
      <ClassName classId={classId} target={state?.target ?? null} />
    </span>
  );
};

const Unregistered = ({ target }: { readonly target: ViewTarget }) => {
  const { t } = useI18n();
  return (
    <p role="status" className={styles.empty}>
      {t("shell.view_unregistered")} <code>{target.view}</code>
    </p>
  );
};

const ClassView = ({ tabId, target }: { readonly tabId: string; readonly target: ViewTarget }) => {
  const registry = useRegistry();
  if (target.view === "config" || target.view === "telemetry") {
    return <Unregistered target={target} />;
  }
  const view = viewOf(registry, target.view);
  return view === undefined ? <Unregistered target={target} /> : <view.Content tabId={tabId} target={target} />;
};

const ClassEmpty = ({ classId, tabId }: { readonly classId: string; readonly tabId: string }) => {
  const registry = useRegistry();
  const Empty = isClassId(classId) ? registry.classes[classId]?.Empty : undefined;
  return Empty === undefined ? <p className={styles.empty}>{classId}</p> : <Empty tabId={tabId} />;
};

export const Framed = ({ classId, alone }: { readonly classId: string; readonly alone: boolean }) => {
  const state = useClassState(classId);
  const [slot, setSlot] = useState<HTMLElement | null>(null);
  const [end, setEnd] = useState<HTMLElement | null>(null);
  if (state === undefined) {
    return null;
  }
  const { target } = state;
  return (
    <div className={styles.framed} data-class={classId} data-view={target?.view}>
      <div className={styles.row2}>
        <div ref={setSlot} className={styles.slot} data-control-bar={classId} />
        {alone ? null : <RowEnd classId={classId} target={target} />}
        <div ref={setEnd} className={styles.slotEnd} data-control-bar-end={classId} />
      </div>
      <ControlBarContext value={slot}>
        <ControlBarEndContext value={end}>
          <div className={styles.body}>
            <ErrorBoundary key={state.serial} owner={classId}>
              {target === null ? (
                <ClassEmpty classId={classId} tabId={classId} />
              ) : (
                <ClassView tabId={classId} target={target} />
              )}
            </ErrorBoundary>
          </div>
        </ControlBarEndContext>
      </ControlBarContext>
    </div>
  );
};

const dotOf = (world: WorldSnapshot, sessionId: string): SessionDot | null => {
  const session = world.sessions.find((item) => item.id === sessionId);
  return session === undefined ? null : sessionDot(session, jobSessions(world.jobs));
};

const ChatTitle = ({ sessionId }: { readonly sessionId: string }) => {
  const { t } = useI18n();
  const title = useSessionTitle(sessionId) ?? sessionId;
  const dot = useWorld((world) => dotOf(world, sessionId));
  return (
    <span className={styles.chatName} data-chat-tab={sessionId}>
      {dot === null ? null : <span className={styles.dot} data-state={dot} role="img" aria-label={t(`shell.chat.${dot}`)} />}
      <span className={styles.chatTitle}>{title}</span>
    </span>
  );
};

const NewChatTitle = () => {
  const { t } = useI18n();
  return (
    <span className={styles.chatName} data-chat-tab={NEW_CHAT}>
      <span className={styles.chatTitle}>{t("shell.new_chat")}</span>
    </span>
  );
};

const stop = (event: { readonly stopPropagation: () => void }): void => {
  event.stopPropagation();
};

const ChatPin = ({ sessionId }: { readonly sessionId: string }) => {
  const { t } = useI18n();
  const workspace = useWorkspace();
  const pinned = useWorkspaceState((state) => state.pinned.includes(sessionId));
  const free = useWorkspaceState(() => workspace.canPin());
  const label = t(pinned ? "shell.unpin" : "shell.pin");
  return (
    <button
      type="button"
      className={styles.pin}
      aria-pressed={pinned}
      aria-label={label}
      title={label}
      disabled={!pinned && !free}
      data-pin={sessionId}
      onPointerDown={stop}
      onMouseDown={stop}
      onClick={(event) => {
        event.stopPropagation();
        workspace.togglePin(sessionId);
      }}
    >
      <PinIcon />
    </button>
  );
};

const ChatPlus = ({ tabset }: { readonly tabset: TabSetNode }) => {
  const { t } = useI18n();
  const workspace = useWorkspace();
  return (
    <button
      type="button"
      className={styles.icon}
      title={t("shell.new_chat_add")}
      aria-label={t("shell.new_chat_add")}
      aria-pressed={tabset.getSelectedNode()?.getId() === NEW_CHAT}
      data-chat-plus=""
      onClick={workspace.showNewChat}
    >
      <PlusIcon />
    </button>
  );
};

const ChatAlone = ({ tabset }: { readonly tabset: TabSetNode }) => {
  const selected = tabset.getSelectedNode()?.getId();
  if (selected === undefined || selected === NEW_CHAT) {
    return <OpenEmptyAlone classId="session" />;
  }
  return <OpenAlone target={{ view: "session", session_id: selected.slice(chatTabId("").length) }} />;
};

const SessionPane = ({ tabId, sessionId }: { readonly tabId: string; readonly sessionId: string }) => (
  <div className={styles.pane} data-chat={sessionId}>
    <ErrorBoundary owner={sessionId}>
      <ClassView tabId={tabId} target={{ view: "session", session_id: sessionId }} />
    </ErrorBoundary>
  </div>
);

const NewChatPane = ({ tabId }: { readonly tabId: string }) => (
  <div className={styles.pane} data-chat={NEW_CHAT}>
    <ErrorBoundary owner={NEW_CHAT}>
      <ClassEmpty classId="session" tabId={tabId} />
    </ErrorBoundary>
  </div>
);

const chatFactory = (node: TabNode): ReactNode => {
  const id = node.getId();
  return id === NEW_CHAT ? <NewChatPane tabId={id} /> : <SessionPane tabId={id} sessionId={id.slice(chatTabId("").length)} />;
};

const chatPlaceholder = (): ReactNode => <NewChatPane tabId={NEW_CHAT} />;

const ChatLayer = ({ alone }: { readonly alone: boolean }) => {
  const runtime = useRuntime();
  const translate = useTranslator();
  const renderTab = useCallback(
    (node: TabNode, values: ITabRenderValues): void => {
      const id = node.getId();
      if (id === NEW_CHAT) {
        values.content = (
          <RuntimeScope runtime={runtime}>
            <NewChatTitle />
          </RuntimeScope>
        );
        return;
      }
      const sessionId = id.slice(chatTabId("").length);
      values.content = (
        <RuntimeScope runtime={runtime}>
          <ChatTitle sessionId={sessionId} />
        </RuntimeScope>
      );
      values.buttons.push(
        <RuntimeScope key="pin" runtime={runtime}>
          <ChatPin sessionId={sessionId} />
        </RuntimeScope>,
      );
    },
    [runtime],
  );
  const renderTabSet = useCallback(
    (node: TabSetNode | BorderNode, values: ITabSetRenderValues): void => {
      if (!(node instanceof TabSetNode)) {
        return;
      }
      values.buttons.push(<ChatPlus key="plus" tabset={node} />);
      if (!alone) {
        values.buttons.push(<ChatAlone key="alone" tabset={node} />);
      }
    },
    [alone],
  );
  return (
    <div className={styles.chatLayer} data-layer="chats">
      <Layout
        model={runtime.workspace.chat}
        factory={chatFactory}
        onRenderTab={renderTab}
        onRenderTabSet={renderTabSet}
        onTabSetPlaceHolder={chatPlaceholder}
        i18nTranslator={translate}
        invalidateTabContentOnParentRender={false}
        supportsPopout={false}
      />
    </div>
  );
};

export const ClassFrame = ({ classId, alone }: { readonly classId: string; readonly alone: boolean }) =>
  classId === "session" ? <ChatLayer alone={alone} /> : <Framed classId={classId} alone={alone} />;

const classFactory = (node: TabNode): ReactNode => <ClassFrame classId={node.getId()} alone={false} />;

const SettingsButton = () => {
  const { t } = useI18n();
  const navigate = useNavigation();
  return (
    <button
      type="button"
      className={styles.gear}
      title={t("shell.open_settings")}
      aria-label={t("shell.open_settings")}
      data-open-config=""
      onClick={() => navigate({ view: "config" })}
    >
      <GearIcon />
    </button>
  );
};

const holdsSession = (node: TabSetNode): boolean => node.getChildren().some((child) => child.getId() === "session");

const ClassLayer = () => {
  const runtime = useRuntime();
  const translate = useTranslator();
  const renderTab = useCallback(
    (node: TabNode, values: ITabRenderValues): void => {
      values.content = (
        <RuntimeScope runtime={runtime}>
          <ClassTitle classId={node.getId()} />
        </RuntimeScope>
      );
    },
    [runtime],
  );
  const renderTabSet = useCallback((node: TabSetNode | BorderNode, values: ITabSetRenderValues): void => {
    if (node instanceof TabSetNode && holdsSession(node)) {
      values.buttons.push(<SettingsButton key="settings" />);
    }
  }, []);
  return (
    <div className={styles.classLayer} data-layer="classes">
      <Layout
        model={runtime.workspace.outer}
        factory={classFactory}
        onRenderTab={renderTab}
        onRenderTabSet={renderTabSet}
        i18nTranslator={translate}
        invalidateTabContentOnParentRender={false}
        supportsPopout={false}
      />
    </div>
  );
};

const InvalidLink = ({ hash }: { readonly hash: string }) => {
  const { t } = useI18n();
  const workspace = useWorkspace();
  return (
    <div role="alert" className={styles.alert} data-invalid-link="">
      <strong>{t("shell.invalid_link")}</strong>
      <code className={styles.hash}>{hash}</code>
      <button type="button" onClick={workspace.dismissInvalid}>
        {t("common.close")}
      </button>
    </div>
  );
};

const ReportFailed = ({ reportId, error }: { readonly reportId: string; readonly error: unknown }) => {
  const { t } = useI18n();
  const workspace = useWorkspace();
  return (
    <div className={styles.alert} data-report-failed={reportId}>
      <strong>{t("shell.report_failed")}</strong>
      <code className={styles.hash}>{reportId}</code>
      <ErrorAlert error={error} />
      <button type="button" onClick={workspace.dismissReportFailure}>
        {t("common.close")}
      </button>
    </div>
  );
};

export const CenterContent = ({ children }: { readonly children?: ReactNode }) => {
  const invalid = useWorkspaceState((state) => state.invalid);
  const failure = useWorkspaceState((state) => state.reportFailure);
  return (
    <div className={styles.center} data-toggles={children !== undefined}>
      {invalid === null ? null : <InvalidLink hash={invalid} />}
      {failure === null ? null : <ReportFailed reportId={failure.reportId} error={failure.error} />}
      <div className={styles.stage}>
        <ClassLayer />
        {children}
      </div>
    </div>
  );
};
