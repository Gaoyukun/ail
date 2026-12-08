import { Suspense, lazy, useState } from "react";
import type { KeyboardEvent } from "react";
import { useWords } from "../../i18n/index.ts";
import { TERMINAL_CONNECTING, describeError, hasEnded, useAccessMode, useDeskCommands } from "../../runtime/react.tsx";
import type { TerminalState } from "../../runtime/react.tsx";
import { useRead } from "../../runtime/reads.tsx";
import { ControlBar } from "../../ui/bar.tsx";
import type { TabProps } from "../../ui/contributions.ts";
import { ControlOnly } from "../../ui/ControlOnly.tsx";
import { shellName, toneOf } from "./derive.ts";
import styles from "./terminals.module.css";
import { TERMINAL_WORDS } from "./words.ts";
import type { TerminalFinder, TerminalSize } from "./XtermView.tsx";

const XtermView = lazy(() => import("./XtermView.tsx"));

const NO_INPUT = Object.freeze({ params: {}, query: {}, body: null });

const useHead = (terminalId: string): { readonly title: string; readonly where: string } => {
  const { t } = useWords(TERMINAL_WORDS);
  const list = useRead("TerminalList", NO_INPUT);
  if (list.status === "loading") {
    return { title: t("terminals.terminal"), where: `${terminalId} · ${t("terminals.reading_list")}` };
  }
  if (list.status === "error") {
    const { code, message } = describeError(list.error);
    return { title: t("terminals.terminal"), where: `${terminalId} · ${t("terminals.list_unreadable")}：${code} ${message}` };
  }
  const terminal = list.data.items.find((item) => item.id === terminalId);
  if (terminal === undefined) {
    return { title: t("terminals.terminal"), where: `${terminalId} · ${t("terminals.not_listed")}` };
  }
  return { title: shellName(terminal.shell), where: `${terminal.client} · ${terminal.cwd} · ${terminalId}` };
};

const statusDetail = (state: TerminalState, replaced: string): string | null => {
  if (state.status.kind === "error") {
    return `${state.status.code}: ${state.status.message}`;
  }
  if (state.status.kind === "replaced") {
    return replaced;
  }
  if (state.violation !== null) {
    const { code, message } = describeError(state.violation);
    return `${code}: ${message}`;
  }
  return null;
};

const Search = ({ finder }: { readonly finder: TerminalFinder | null }) => {
  const { t } = useWords(TERMINAL_WORDS);
  const [query, setQuery] = useState("");
  const [found, setFound] = useState(true);
  const find = (backwards: boolean): void => {
    if (query !== "" && finder !== null) {
      setFound(finder.find(query, backwards));
    }
  };
  const onKey = (event: KeyboardEvent<HTMLInputElement>): void => {
    if (event.key === "Enter") {
      event.preventDefault();
      find(event.shiftKey);
    }
  };
  return (
    <span className={styles.search}>
      <input
        type="search"
        aria-label={t("terminals.find")}
        placeholder={t("terminals.find_placeholder")}
        value={query}
        data-missing={!found}
        onChange={(event) => {
          setQuery(event.target.value);
          setFound(true);
        }}
        onKeyDown={onKey}
        data-terminal-find=""
      />
      <button type="button" title={t("terminals.previous_key")} aria-label={t("terminals.previous")} onClick={() => find(true)} data-find="previous">
        ↑
      </button>
      <button type="button" title={t("terminals.next_key")} aria-label={t("terminals.next")} onClick={() => find(false)} data-find="next">
        ↓
      </button>
      {found ? null : (
        <span className={styles.missing} title={`${t("terminals.not_found")}「${query}」`} data-terminal-not-found="">
          {t("terminals.not_found")}
        </span>
      )}
    </span>
  );
};

const EndButton = ({ terminalId }: { readonly terminalId: string }) => {
  const { t } = useWords(TERMINAL_WORDS);
  const commands = useDeskCommands();
  const [busy, setBusy] = useState(false);
  const [ended, setEnded] = useState(false);
  const [failure, setFailure] = useState<unknown>(null);
  const end = async (): Promise<void> => {
    setBusy(true);
    setFailure(null);
    try {
      await commands.closeTerminal({ params: { id: terminalId }, query: {}, body: null });
      setEnded(true);
    } catch (error) {
      setFailure(error);
    } finally {
      setBusy(false);
    }
  };
  const problem = failure === null ? null : describeError(failure);
  return (
    <>
      <button
        type="button"
        className={styles.action}
        disabled={busy || ended}
        title={t("terminals.end_tip")}
        onClick={() => void end()}
        data-write="terminal.close"
        data-end-terminal={terminalId}
      >
        {t("terminals.end")}
      </button>
      {problem === null ? null : (
        <span role="alert" className={styles.detail} data-tone="ended" data-code={problem.code} title={`${problem.code}: ${problem.message}`}>
          {t("terminals.end_failed")}：{problem.code} {problem.message}
        </span>
      )}
    </>
  );
};

interface HeadProps {
  readonly terminalId: string;
  readonly state: TerminalState;
  readonly finder: TerminalFinder | null;
  readonly size: TerminalSize | null;
  readonly onReconnect: () => void;
}

export const ConsoleHead = ({ terminalId, state, finder, size, onReconnect }: HeadProps) => {
  const { t } = useWords(TERMINAL_WORDS);
  const { title, where } = useHead(terminalId);
  const { status } = state;
  const tone = toneOf(status);
  const label = `${t(`terminals.status.${status.kind}`)}${status.kind === "exited" ? ` ${status.code}` : ""}`;
  const detail = statusDetail(state, t("terminals.replaced_detail"));
  const sizeText = size === null ? "" : `${size.cols} × ${size.rows}`;
  return (
    <div className={styles.head} data-terminal-head={terminalId} data-terminal-state={status.kind}>
      <h2 className={styles.title} title={title}>
        {title}
      </h2>
      <span className={styles.where} title={where}>
        {where}
      </span>
      <span role="status" className={styles.status} data-tone={tone} title={detail === null ? label : `${label}：${detail}`} data-terminal-status={status.kind}>
        {label}
      </span>
      {hasEnded(status) ? (
        <button type="button" className={styles.action} onClick={onReconnect} data-write="terminal.io" data-reconnect="">
          {t("terminals.reconnect")}
        </button>
      ) : null}
      {detail === null ? null : (
        <span className={styles.detail} data-tone={tone} role={tone === "ended" ? "alert" : undefined} title={detail}>
          {detail}
        </span>
      )}
      {state.skipped ? (
        <span className={styles.detail} title={t("terminals.skipped")} data-terminal-skipped="">
          {t("terminals.skipped")}
        </span>
      ) : null}
      <Search finder={finder} />
      <span className={styles.size} aria-label={t("terminals.size")} title={sizeText} data-terminal-size={sizeText}>
        {sizeText}
      </span>
      <EndButton terminalId={terminalId} />
    </div>
  );
};

const ControlTerminal = ({ terminalId }: { readonly terminalId: string }) => {
  const { t } = useWords(TERMINAL_WORDS);
  const [generation, setGeneration] = useState(0);
  const [state, setState] = useState<TerminalState>(TERMINAL_CONNECTING);
  const [finder, setFinder] = useState<TerminalFinder | null>(null);
  const [size, setSize] = useState<TerminalSize | null>(null);
  const reconnect = (): void => {
    setState(TERMINAL_CONNECTING);
    setGeneration((current) => current + 1);
  };
  return (
    <div className={styles.console} data-terminal-tab={terminalId}>
      <ControlBar>
        <ConsoleHead terminalId={terminalId} state={state} finder={finder} size={size} onReconnect={reconnect} />
      </ControlBar>
      <div className={styles.screen}>
        <Suspense fallback={<p className={styles.loading}>{t("terminals.loading_screen")}</p>}>
          <XtermView key={generation} terminalId={terminalId} label={t("terminals.screen")} onState={setState} onFinder={setFinder} onSize={setSize} />
        </Suspense>
      </div>
    </div>
  );
};

export const TerminalTab = ({ target }: TabProps<"terminal">) => {
  const { t } = useWords(TERMINAL_WORDS);
  return useAccessMode() === "control" ? (
    <ControlOnly>
      <ControlTerminal key={target.terminal_id} terminalId={target.terminal_id} />
    </ControlOnly>
  ) : (
    <p role="alert" className={styles.readonly} data-terminal-readonly="">
      {t("terminals.readonly")}
    </p>
  );
};
