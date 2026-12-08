import { describe, expect, it } from "vitest";
import { ContractError } from "../../src/domain/errors.ts";
import { TERMINAL_CONNECTING, createTerminalOpener } from "../../src/domain/terminal.ts";
import type { TerminalIo, TerminalState } from "../../src/domain/terminal.ts";
import { createDeskRuntime } from "../../src/runtime/runtime.ts";
import { createFakePlatform, eventsOf } from "../support/platform.ts";
import type { FakePlatform } from "../support/platform.ts";
import type { FakeSocket } from "../support/socket.ts";

interface Opened {
  readonly fake: FakePlatform;
  readonly io: TerminalIo;
  readonly socket: FakeSocket;
  readonly states: TerminalState[];
  readonly bytes: Uint8Array[];
}

const opened = (terminalId = "pty_1"): Opened => {
  const fake = createFakePlatform();
  const states: TerminalState[] = [];
  const bytes: Uint8Array[] = [];
  const io = createTerminalOpener(fake.platform)(terminalId, {
    bytes: (data) => bytes.push(data),
    state: (state) => states.push(state),
  });
  return { fake, io, socket: fake.sockets.last(), states, bytes };
};

const live = (): Opened => {
  const terminal = opened();
  terminal.socket.open();
  terminal.socket.receive({ t: "replayed" });
  return terminal;
};

const kinds = (states: readonly TerminalState[]): string[] => states.map((state) => state.status.kind);

const last = (states: readonly TerminalState[]): TerminalState => {
  const state = states.at(-1);
  if (state === undefined) {
    throw new Error("the sink got no state");
  }
  return state;
};

describe("f_9_terminal_io", () => {
  it("f_9_terminal_io_connects_to_its_io_path_and_turns_live_after_the_replay", () => {
    const terminal = opened("pty_a b");
    expect(terminal.socket.path).toBe("/api/terminals/pty_a%20b/io");
    expect(terminal.states).toEqual([]);
    terminal.socket.open();
    terminal.socket.receiveBytes(new Uint8Array([104, 105]));
    terminal.socket.receive({ t: "replayed" });
    terminal.socket.receiveBytes(new Uint8Array([10]));
    expect(kinds(terminal.states)).toEqual(["replaying", "live"]);
    expect(terminal.bytes).toEqual([new Uint8Array([104, 105]), new Uint8Array([10])]);
  });

  it("f_9_terminal_io_parses_each_control_frame", () => {
    const skipped = live();
    skipped.socket.receive({ t: "skipped" });
    expect(last(skipped.states)).toEqual({ status: { kind: "live" }, skipped: true, violation: null });

    const replaced = live();
    replaced.socket.receive({ t: "replaced" });
    expect(last(replaced.states).status).toEqual({ kind: "replaced" });

    const exited = live();
    exited.socket.receive({ t: "exited", code: 3 });
    expect(last(exited.states).status).toEqual({ kind: "exited", code: 3 });

    const failed = live();
    failed.socket.receive({ t: "error", code: "TERMINAL_FAILED", message: "workstation went offline" });
    expect(last(failed.states).status).toEqual({ kind: "error", code: "TERMINAL_FAILED", message: "workstation went offline" });
    expect(eventsOf(failed.fake.logs(), "terminal.error").map((entry) => entry.fields)).toEqual([
      { terminal_id: "pty_1", code: "TERMINAL_FAILED", message: "workstation went offline" },
    ]);
  });

  it("f_9_terminal_io_off_schema_frames_are_contract_errors_and_the_connection_stays", () => {
    const terminal = live();
    for (const frame of [{ t: "exited" }, { t: "resize", cols: 1, rows: 1 }, { t: "replayed", extra: true }, { type: "replayed" }]) {
      terminal.socket.receive(frame);
    }
    terminal.socket.receiveText("{not json");
    const state = last(terminal.states);
    expect(state.status).toEqual({ kind: "live" });
    expect(state.violation).toBeInstanceOf(ContractError);
    expect(eventsOf(terminal.fake.logs(), "terminal.contract_violation").map((entry) => [entry.level, entry.fields["frame"]])).toEqual([
      ["error", "exited"],
      ["error", "resize"],
      ["error", "replayed"],
      ["error", "(no t)"],
      ["error", "(not JSON)"],
    ]);
    expect(terminal.socket.closedByClient()).toBe(false);
    terminal.io.input("x");
    expect(terminal.socket.sent()).toEqual([new Uint8Array([120])]);
  });

  it("f_9_terminal_io_input_is_utf8_bytes_and_resize_is_a_text_frame", () => {
    const terminal = opened();
    terminal.io.resize(80, 24);
    terminal.io.resize(120, 40);
    expect(terminal.socket.sent()).toEqual([]);
    terminal.socket.open();
    terminal.io.resize(120, 40);
    terminal.socket.receive({ t: "replayed" });
    terminal.io.input("é\r");
    terminal.io.input(new Uint8Array([0xff, 0x00]));
    terminal.io.resize(100, 30);
    expect(terminal.socket.sent()).toEqual([
      { t: "resize", cols: 120, rows: 40 },
      new Uint8Array([0xc3, 0xa9, 0x0d]),
      new Uint8Array([0xff, 0x00]),
      { t: "resize", cols: 100, rows: 30 },
    ]);
    expect(() => terminal.io.resize(0, 24)).toThrow(RangeError);
  });

  it("f_9_terminal_io_takes_input_only_while_live", () => {
    const terminal = opened();
    expect(() => terminal.io.input("a")).toThrow(/connecting/);
    terminal.socket.open();
    expect(() => terminal.io.input("a")).toThrow(/replaying/);
    terminal.socket.receive({ t: "replayed" });
    terminal.io.input("a");
    terminal.socket.receive({ t: "exited", code: 0 });
    expect(() => terminal.io.input("b")).toThrow(/exited/);
    expect(terminal.socket.sent()).toEqual([new Uint8Array([97])]);
  });

  it("f_9_terminal_io_does_not_reconnect_and_keeps_why_it_ended", () => {
    const exited = live();
    exited.socket.receive({ t: "exited", code: 0 });
    exited.socket.close(1000, "");
    expect(kinds(exited.states)).toEqual(["replaying", "live", "exited"]);

    const dropped = live();
    dropped.socket.close(1006, "");
    expect(last(dropped.states).status).toEqual({ kind: "closed" });
    expect(eventsOf(dropped.fake.logs(), "terminal.disconnected").map((entry) => entry.fields)).toEqual([
      { terminal_id: "pty_1", code: 1006, reason: "" },
    ]);
    dropped.fake.clock.advance(60_000);
    expect(dropped.fake.sockets.all()).toHaveLength(1);

    const refused = opened();
    refused.socket.close(1006, "");
    expect(kinds(refused.states)).toEqual(["closed"]);
  });

  it("f_9_terminal_io_closed_by_the_page_goes_quiet", () => {
    const terminal = live();
    terminal.io.close();
    expect(terminal.socket.closedByClient()).toBe(true);
    terminal.socket.receiveBytes(new Uint8Array([1]));
    terminal.socket.receive({ t: "exited", code: 0 });
    terminal.socket.close(1000, "");
    expect(kinds(terminal.states)).toEqual(["replaying", "live"]);
    expect(terminal.bytes).toEqual([]);
  });

  it("f_9_terminal_io_exists_only_on_the_control_runtime", () => {
    expect(createDeskRuntime(createFakePlatform().platform, "readonly").openTerminal).toBeNull();
    expect(createDeskRuntime(createFakePlatform().platform, "control").openTerminal).toBeTypeOf("function");
    expect(TERMINAL_CONNECTING.status).toEqual({ kind: "connecting" });
  });
});
