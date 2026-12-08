import { spawn } from "node:child_process";
import { existsSync, mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import type { Readable, Writable } from "node:stream";
import { clearTimeout as cancel, setTimeout as schedule } from "node:timers";
import { setTimeout as delay } from "node:timers/promises";
import { z } from "zod";

const COMMAND_TIMEOUT_MS = 30_000;

const Message = z.looseObject({
  id: z.number().int().optional(),
  result: z.unknown().optional(),
  error: z.looseObject({ message: z.string() }).optional(),
  method: z.string().optional(),
  params: z.record(z.string(), z.unknown()).optional(),
  sessionId: z.string().optional(),
});

export interface CdpEvent {
  readonly method: string;
  readonly params: Readonly<Record<string, unknown>>;
  readonly sessionId: string | null;
}

export interface Browser {
  readonly pid: number;
  readonly send: (method: string, params: Readonly<Record<string, unknown>>, sessionId: string | null) => Promise<unknown>;
  readonly onEvent: (listener: (event: CdpEvent) => void) => () => void;
  readonly close: () => Promise<void>;
}

interface Pending {
  readonly method: string;
  readonly resolve: (value: unknown) => void;
  readonly reject: (error: Error) => void;
  readonly timer: ReturnType<typeof schedule>;
}

const BROWSER_FLAGS: readonly string[] = Object.freeze([
  "--headless=new",
  "--remote-debugging-pipe",
  "--no-first-run",
  "--no-default-browser-check",
  "--disable-extensions",
  "--disable-sync",
  "--disable-background-networking",
  "--disable-component-update",
]);

export const resolveBrowser = (edge: string | null): string => {
  if (edge === null && process.platform === "win32") {
    const programs = process.env["ProgramFiles(x86)"];
    if (programs === undefined) {
      throw new Error("ProgramFiles(x86) is not set; pass --edge");
    }
    return resolveBrowser(`${programs}\\Microsoft\\Edge\\Application\\msedge.exe`);
  }
  const browser = edge ?? "microsoft-edge";
  if ((browser.includes("/") || browser.includes("\\")) && !existsSync(browser)) {
    throw new Error(`the browser ${browser} does not exist; pass --edge`);
  }
  return browser;
};

export const launchBrowser = (executable: string, flags: readonly string[] = []): Browser => {
  const profile = mkdtempSync(join(tmpdir(), "ail-e2e-edge-"));
  const pending = new Map<number, Pending>();
  const listeners = new Set<(event: CdpEvent) => void>();
  const stderr: string[] = [];
  let buffered = Buffer.alloc(0);
  let nextId = 1;
  let exited: string | null = null;

  const failAll = (reason: string): void => {
    for (const entry of pending.values()) {
      cancel(entry.timer);
      entry.reject(new Error(`${entry.method}: ${reason}`));
    }
    pending.clear();
  };

  const child = spawn(executable, [...BROWSER_FLAGS, ...flags, `--user-data-dir=${profile}`, "about:blank"], {
    stdio: ["ignore", "ignore", "pipe", "pipe", "pipe"],
  });
  child.once("error", (error) => {
    exited = `the browser failed: ${error.message}`;
    failAll(exited);
  });
  const pid = child.pid;
  if (pid === undefined) {
    throw new Error(`could not start the browser ${executable}`);
  }
  const input = child.stdio[3] as Writable;
  const output = child.stdio[4] as Readable;

  const dispatch = (text: string): void => {
    const raw: unknown = JSON.parse(text);
    const message = Message.parse(raw);
    if (message.id !== undefined) {
      const entry = pending.get(message.id);
      if (entry === undefined) {
        throw new Error(`the browser answered unknown command ${message.id}`);
      }
      pending.delete(message.id);
      cancel(entry.timer);
      if (message.error !== undefined) {
        entry.reject(new Error(`${entry.method}: ${message.error.message}`));
      } else {
        entry.resolve(message.result);
      }
      return;
    }
    if (message.method !== undefined) {
      const event: CdpEvent = { method: message.method, params: message.params ?? {}, sessionId: message.sessionId ?? null };
      for (const listener of [...listeners]) {
        listener(event);
      }
    }
  };

  output.on("data", (chunk: Buffer) => {
    buffered = Buffer.concat([buffered, chunk]);
    for (let end = buffered.indexOf(0); end !== -1; end = buffered.indexOf(0)) {
      const text = buffered.subarray(0, end).toString("utf8");
      buffered = buffered.subarray(end + 1);
      dispatch(text);
    }
  });
  child.stderr?.on("data", (chunk: Buffer) => {
    stderr.push(chunk.toString("utf8"));
    stderr.splice(0, Math.max(0, stderr.length - 50));
  });
  child.on("exit", (code, signal) => {
    exited = `the browser exited (code ${code ?? "none"}, signal ${signal ?? "none"}): ${stderr.join("").slice(-2000)}`;
    failAll(exited);
  });

  const send = (method: string, params: Readonly<Record<string, unknown>>, sessionId: string | null): Promise<unknown> => {
    if (exited !== null) {
      return Promise.reject(new Error(`${method}: ${exited}`));
    }
    const id = nextId;
    nextId += 1;
    const { promise, resolve, reject } = Promise.withResolvers<unknown>();
    const timer = schedule(() => {
      pending.delete(id);
      reject(new Error(`${method}: no answer within ${COMMAND_TIMEOUT_MS} ms`));
    }, COMMAND_TIMEOUT_MS);
    pending.set(id, { method, resolve, reject, timer });
    input.write(`${JSON.stringify(sessionId === null ? { id, method, params } : { id, method, params, sessionId })}\0`);
    return promise;
  };

  const close = async (): Promise<void> => {
    if (exited === null) {
      const gone = new Promise<void>((resolve) => child.once("exit", () => resolve()));
      await send("Browser.close", {}, null).catch(() => undefined);
      await Promise.race([gone, delay(10_000, undefined, { ref: false })]);
      if (exited === null) {
        child.kill();
        await gone;
      }
    }
    rmSync(profile, { recursive: true, force: true, maxRetries: 20, retryDelay: 250 });
  };

  return Object.freeze({
    pid,
    send,
    onEvent: (listener: (event: CdpEvent) => void) => {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
    close,
  });
};
