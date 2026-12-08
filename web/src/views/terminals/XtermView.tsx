import { FitAddon } from "@xterm/addon-fit";
import { SearchAddon } from "@xterm/addon-search";
import { WebLinksAddon } from "@xterm/addon-web-links";
import { Terminal } from "@xterm/xterm";
import type { ITheme } from "@xterm/xterm";
import "@xterm/xterm/css/xterm.css";
import { useCallback } from "react";
import { acceptsInput, useOpenTerminal } from "../../runtime/react.tsx";
import type { TerminalState } from "../../runtime/react.tsx";
import { useOpenWindow } from "../../runtime/views.tsx";
import { mountRef } from "../../ui/primitives.ts";
import styles from "./terminals.module.css";

export interface TerminalFinder {
  readonly find: (query: string, backwards: boolean) => boolean;
}

export interface TerminalSize {
  readonly cols: number;
  readonly rows: number;
}

export interface XtermViewProps {
  readonly terminalId: string;
  readonly label: string;
  readonly onState: (state: TerminalState) => void;
  readonly onFinder: (finder: TerminalFinder | null) => void;
  readonly onSize: (size: TerminalSize) => void;
}

const tokenOf = (style: CSSStyleDeclaration, name: string): string => {
  const value = style.getPropertyValue(name).trim();
  if (value === "") {
    throw new Error(`the skin token ${name} is not defined, so the terminal has no colors`);
  }
  return value;
};

const themeOf = (style: CSSStyleDeclaration): ITheme => ({
  background: tokenOf(style, "--desk-term-bg"),
  foreground: tokenOf(style, "--desk-term-fg"),
  cursor: tokenOf(style, "--desk-accent"),
  selectionBackground: tokenOf(style, "--desk-term-selection"),
});

const binaryBytes = (data: string): Uint8Array => Uint8Array.from(data, (char) => char.charCodeAt(0) & 0xff);

const XtermView = ({ terminalId, label, onState, onFinder, onSize }: XtermViewProps) => {
  const openTerminal = useOpenTerminal();
  const openWindow = useOpenWindow();
  const ref = useCallback(
    mountRef<HTMLDivElement>((element) => {
      const style = getComputedStyle(element);
      const term = new Terminal({
        theme: themeOf(style),
        fontFamily: tokenOf(style, "--desk-font-mono"),
        fontSize: 13,
        cursorBlink: true,
        disableStdin: true,
      });
      const fit = new FitAddon();
      const search = new SearchAddon();
      term.loadAddon(fit);
      term.loadAddon(search);
      term.loadAddon(new WebLinksAddon((_event, uri) => openWindow(uri)));
      term.open(element);
      const io = openTerminal(terminalId, {
        bytes: (data) => term.write(data),
        state: (state) => {
          term.options.disableStdin = !acceptsInput(state.status);
          onState(state);
        },
      });
      const subscriptions = [
        term.onData((data) => io.input(data)),
        term.onBinary((data) => io.input(binaryBytes(data))),
        term.onResize(({ cols, rows }) => {
          io.resize(cols, rows);
          onSize({ cols, rows });
        }),
      ];
      const observer = new ResizeObserver(([entry]) => {
        if (entry !== undefined && entry.contentRect.width > 0 && entry.contentRect.height > 0) {
          fit.fit();
        }
      });
      observer.observe(element);
      io.resize(term.cols, term.rows);
      onSize({ cols: term.cols, rows: term.rows });
      onFinder({ find: (query, backwards) => (backwards ? search.findPrevious(query) : search.findNext(query)) });
      term.focus();
      return () => {
        onFinder(null);
        observer.disconnect();
        for (const subscription of subscriptions) {
          subscription.dispose();
        }
        io.close();
        term.dispose();
      };
    }),
    [openTerminal, openWindow, terminalId, onState, onFinder, onSize],
  );
  return <div ref={ref} className={styles.host} role="group" aria-label={label} data-write="terminal.io" data-terminal-screen={terminalId} />;
};

export default XtermView;
