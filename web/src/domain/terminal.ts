import { z } from "zod";
import { ContractError, issuesOf } from "./errors.ts";
import type { ContractIssue } from "./errors.ts";
import type { Platform, SocketFrame } from "./ports.ts";

export type TerminalStatus =
  | { readonly kind: "connecting" }
  | { readonly kind: "replaying" }
  | { readonly kind: "live" }
  | { readonly kind: "replaced" }
  | { readonly kind: "exited"; readonly code: number }
  | { readonly kind: "error"; readonly code: string; readonly message: string }
  | { readonly kind: "closed" };

export interface TerminalState {
  readonly status: TerminalStatus;
  readonly skipped: boolean;
  readonly violation: ContractError | null;
}

export interface TerminalSink {
  readonly bytes: (data: Uint8Array) => void;
  readonly state: (state: TerminalState) => void;
}

export interface TerminalIo {
  readonly input: (data: string | Uint8Array) => void;
  readonly resize: (cols: number, rows: number) => void;
  readonly close: () => void;
}

export type OpenTerminal = (terminalId: string, sink: TerminalSink) => TerminalIo;

export const TERMINAL_CONNECTING: TerminalState = Object.freeze({
  status: Object.freeze({ kind: "connecting" }),
  skipped: false,
  violation: null,
});

const ControlFrame = z.discriminatedUnion("t", [
  z.strictObject({ t: z.literal("replayed") }),
  z.strictObject({ t: z.literal("skipped") }),
  z.strictObject({ t: z.literal("replaced") }),
  z.strictObject({ t: z.literal("exited"), code: z.number().int().nonnegative() }),
  z.strictObject({ t: z.literal("error"), code: z.string(), message: z.string() }),
]);

export const terminalIoPath = (terminalId: string): string => `/api/terminals/${encodeURIComponent(terminalId)}/io`;

const isConnected = (status: TerminalStatus): boolean => status.kind === "replaying" || status.kind === "live";

export const acceptsInput = (status: TerminalStatus): boolean => status.kind === "live";

export const hasEnded = (status: TerminalStatus): boolean =>
  status.kind === "replaced" || status.kind === "exited" || status.kind === "error" || status.kind === "closed";

const frameType = (raw: unknown): string =>
  raw !== null && typeof raw === "object" && "t" in raw && typeof raw.t === "string" ? raw.t : "(no t)";

export const createTerminalOpener =
  (platform: Pick<Platform, "socket" | "log">): OpenTerminal =>
  (terminalId, sink) => {
    const path = terminalIoPath(terminalId);
    const encoder = new TextEncoder();
    let state = TERMINAL_CONNECTING;
    let closedByPage = false;
    let wanted: { readonly cols: number; readonly rows: number } | null = null;
    let sentSize: string | null = null;

    const update = (next: Partial<TerminalState>): void => {
      state = { ...state, ...next };
      sink.state(state);
    };

    const violate = (frame: string, issues: readonly ContractIssue[]): void => {
      platform.log("error", "terminal.contract_violation", { terminal_id: terminalId, frame, issues });
      update({ violation: new ContractError(`${path} ${frame}`, issues) });
    };

    const sendSize = (): void => {
      if (wanted === null || !isConnected(state.status)) {
        return;
      }
      const key = `${wanted.cols}x${wanted.rows}`;
      if (key !== sentSize) {
        socket.send(JSON.stringify({ t: "resize", cols: wanted.cols, rows: wanted.rows }));
        sentSize = key;
      }
    };

    const control = (text: string): void => {
      let raw: unknown;
      try {
        raw = JSON.parse(text);
      } catch (error) {
        violate("(not JSON)", [{ path: "", message: String(error) }]);
        return;
      }
      const parsed = ControlFrame.safeParse(raw);
      if (!parsed.success) {
        violate(frameType(raw), issuesOf(parsed.error));
        return;
      }
      const frame = parsed.data;
      switch (frame.t) {
        case "replayed":
          update({ status: { kind: "live" } });
          return;
        case "skipped":
          update({ skipped: true });
          return;
        case "replaced":
          update({ status: { kind: "replaced" } });
          return;
        case "exited":
          update({ status: { kind: "exited", code: frame.code } });
          return;
        case "error":
          platform.log("error", "terminal.error", { terminal_id: terminalId, code: frame.code, message: frame.message });
          update({ status: { kind: "error", code: frame.code, message: frame.message } });
      }
    };

    const socket = platform.socket(path, {
      open: () => {
        if (closedByPage) {
          return;
        }
        update({ status: { kind: "replaying" } });
        sendSize();
      },
      message: (frame: SocketFrame) => {
        if (closedByPage) {
          return;
        }
        if (typeof frame === "string") {
          control(frame);
        } else {
          sink.bytes(frame);
        }
      },
      close: (code, reason) => {
        if (closedByPage || hasEnded(state.status)) {
          return;
        }
        platform.log("info", "terminal.disconnected", { terminal_id: terminalId, code, reason });
        update({ status: { kind: "closed" } });
      },
    });

    return Object.freeze({
      input: (data: string | Uint8Array) => {
        if (!acceptsInput(state.status)) {
          throw new Error(`terminal ${terminalId} is ${state.status.kind} and takes no input`);
        }
        socket.send(typeof data === "string" ? encoder.encode(data) : data);
      },
      resize: (cols: number, rows: number) => {
        if (!Number.isInteger(cols) || !Number.isInteger(rows) || cols < 1 || rows < 1) {
          throw new RangeError(`terminal ${terminalId} cannot be resized to ${cols}x${rows}`);
        }
        wanted = { cols, rows };
        sendSize();
      },
      close: () => {
        closedByPage = true;
        socket.close();
      },
    });
  };
