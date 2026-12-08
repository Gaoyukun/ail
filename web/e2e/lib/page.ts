import { setTimeout as delay } from "node:timers/promises";
import { z } from "zod";
import type { Browser, CdpEvent } from "./cdp.ts";
import { within } from "./time.ts";

export interface Viewport {
  readonly width: number;
  readonly height: number;
  readonly mobile: boolean;
}

export const DESKTOP: Viewport = Object.freeze({ width: 1440, height: 900, mobile: false });

export interface Page {
  readonly url: () => string;
  readonly send: (method: string, params: Readonly<Record<string, unknown>>) => Promise<unknown>;
  readonly navigate: (url: string) => Promise<void>;
  readonly evaluate: <T>(expression: string, schema: z.ZodType<T>) => Promise<T>;
  readonly waitFor: (expression: string, timeoutMs: number) => Promise<void>;
  readonly problems: () => readonly string[];
  readonly expectProblem: (fragment: string) => void;
  readonly requests: () => readonly string[];
  readonly networkQuietMs: () => number;
  readonly dialogs: () => readonly string[];
  readonly close: () => Promise<void>;
}

const Created = z.looseObject({ targetId: z.string() });
const ContextCreated = z.looseObject({ browserContextId: z.string() });
const Attached = z.looseObject({ sessionId: z.string() });
const Navigated = z.looseObject({ errorText: z.string().optional() });
const Evaluated = z.looseObject({
  result: z.looseObject({ value: z.unknown().optional(), description: z.string().optional() }),
  exceptionDetails: z.looseObject({ text: z.string() }).optional(),
});
const RemoteObject = z.looseObject({
  value: z.unknown().optional(),
  description: z.string().optional(),
  preview: z
    .looseObject({ properties: z.array(z.looseObject({ name: z.string(), value: z.string().optional() })), overflow: z.boolean() })
    .optional(),
});
const ConsoleCalled = z.looseObject({ type: z.string(), args: z.array(RemoteObject) });
const ExceptionThrown = z.looseObject({
  exceptionDetails: z.looseObject({ text: z.string(), exception: RemoteObject.optional() }),
});
const LogEntry = z.looseObject({
  entry: z.looseObject({ level: z.string(), text: z.string(), url: z.string().optional() }),
});
const RequestSent = z.looseObject({ requestId: z.string(), type: z.string().optional(), request: z.looseObject({ url: z.string() }) });
const RequestEnded = z.looseObject({ requestId: z.string() });
const SocketCreated = z.looseObject({ url: z.string() });
const DialogOpening = z.looseObject({ type: z.string(), message: z.string() });

const show = (value: z.output<typeof RemoteObject>): string => {
  if (value.value !== undefined) {
    return typeof value.value === "string" ? value.value : JSON.stringify(value.value);
  }
  if (value.preview !== undefined) {
    const fields = value.preview.properties.map((property) => `${property.name}: ${property.value ?? "…"}`);
    return `{${[...fields, ...(value.preview.overflow ? ["…"] : [])].join(", ")}}`;
  }
  return value.description ?? "";
};

export const openPage = async (browser: Browser, viewport: Viewport, isolated = false): Promise<Page> => {
  const context = isolated
    ? ContextCreated.parse(await browser.send("Target.createBrowserContext", {}, null)).browserContextId
    : null;
  const { targetId } = Created.parse(
    await browser.send("Target.createTarget", context === null ? { url: "about:blank" } : { url: "about:blank", browserContextId: context }, null),
  );
  const { sessionId } = Attached.parse(await browser.send("Target.attachToTarget", { targetId, flatten: true }, null));
  const problems: string[] = [];
  const expected: string[] = [];
  const requests: string[] = [];
  const dialogs: string[] = [];
  const inflight = new Set<string>();
  const loads = new Set<() => void>();
  let current = "about:blank";
  let networkAt = Date.now();

  const observe = (event: CdpEvent): void => {
    if (event.sessionId !== sessionId) {
      return;
    }
    switch (event.method) {
      case "Runtime.consoleAPICalled": {
        const call = ConsoleCalled.parse(event.params);
        if (["error", "warning", "assert"].includes(call.type)) {
          problems.push(`console.${call.type}: ${call.args.map(show).join(" ")}`);
        }
        return;
      }
      case "Runtime.exceptionThrown": {
        const { exceptionDetails } = ExceptionThrown.parse(event.params);
        problems.push(`exception: ${exceptionDetails.text} ${exceptionDetails.exception?.description ?? ""}`);
        return;
      }
      case "Log.entryAdded": {
        const { entry } = LogEntry.parse(event.params);
        if (entry.level === "error" || entry.level === "warning") {
          problems.push(`log.${entry.level}: ${entry.text} ${entry.url ?? ""}`);
        }
        return;
      }
      case "Network.requestWillBeSent": {
        const sent = RequestSent.parse(event.params);
        requests.push(sent.request.url);
        if (sent.type !== "EventSource") {
          inflight.add(sent.requestId);
        }
        networkAt = Date.now();
        return;
      }
      case "Network.loadingFinished":
      case "Network.loadingFailed":
        inflight.delete(RequestEnded.parse(event.params).requestId);
        networkAt = Date.now();
        return;
      case "Network.webSocketCreated":
        requests.push(SocketCreated.parse(event.params).url);
        return;
      case "Page.loadEventFired":
        for (const resolve of [...loads]) {
          resolve();
        }
        return;
      case "Page.javascriptDialogOpening": {
        const dialog = DialogOpening.parse(event.params);
        dialogs.push(`${dialog.type} ${JSON.stringify(dialog.message)}`);
        browser.send("Page.handleJavaScriptDialog", { accept: true }, sessionId).catch((error: unknown) => {
          problems.push(`accepting the ${dialog.type} dialog failed: ${String(error)}`);
        });
        return;
      }
    }
  };

  const off = browser.onEvent(observe);
  const send = (method: string, params: Readonly<Record<string, unknown>>): Promise<unknown> =>
    browser.send(method, params, sessionId);

  for (const domain of ["Runtime", "Log", "Network", "Page"]) {
    await send(`${domain}.enable`, {});
  }
  await send("Emulation.setDeviceMetricsOverride", {
    width: viewport.width,
    height: viewport.height,
    deviceScaleFactor: 1,
    mobile: viewport.mobile,
  });
  if (viewport.mobile) {
    await send("Emulation.setTouchEmulationEnabled", { enabled: true, maxTouchPoints: 5 });
  }

  const navigate = async (url: string): Promise<void> => {
    const { promise, resolve } = Promise.withResolvers<void>();
    loads.add(resolve);
    try {
      const { errorText } = Navigated.parse(await send("Page.navigate", { url }));
      if (errorText !== undefined) {
        throw new Error(`navigating to ${url} failed: ${errorText}`);
      }
      await within(promise, 30_000, `loading ${url}`);
      current = url;
    } finally {
      loads.delete(resolve);
    }
  };

  const evaluate = async <T>(expression: string, schema: z.ZodType<T>): Promise<T> => {
    const answer = Evaluated.parse(await send("Runtime.evaluate", { expression, returnByValue: true, awaitPromise: true }));
    if (answer.exceptionDetails !== undefined) {
      throw new Error(`evaluating ${expression} threw: ${answer.exceptionDetails.text} ${answer.result.description ?? ""}`);
    }
    return schema.parse(answer.result.value);
  };

  const waitFor = async (expression: string, timeoutMs: number): Promise<void> => {
    const deadline = Date.now() + timeoutMs;
    while (!(await evaluate(`Boolean(${expression})`, z.boolean()))) {
      if (Date.now() > deadline) {
        throw new Error(`${expression} did not hold within ${timeoutMs} ms on ${current}; problems: ${problems.join(" | ")}`);
      }
      await delay(100);
    }
  };

  const close = async (): Promise<void> => {
    off();
    await browser.send("Target.closeTarget", { targetId }, null);
    if (context !== null) {
      await browser.send("Target.disposeBrowserContext", { browserContextId: context }, null);
    }
  };

  return Object.freeze({
    url: () => current,
    send,
    navigate,
    evaluate,
    waitFor,
    problems: () => [
      ...problems.filter((problem) => !expected.some((fragment) => problem.includes(fragment))),
      ...expected
        .filter((fragment) => !problems.some((problem) => problem.includes(fragment)))
        .map((fragment) => `expected problem never appeared: ${fragment}`),
    ],
    expectProblem: (fragment: string) => {
      expected.push(fragment);
    },
    requests: () => [...requests],
    networkQuietMs: () => (inflight.size > 0 ? 0 : Date.now() - networkAt),
    dialogs: () => [...dialogs],
    close,
  });
};
