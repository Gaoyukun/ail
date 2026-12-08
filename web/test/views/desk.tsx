import { act } from "@testing-library/react";
import type { ReactNode } from "react";
import type { AccessMode } from "../../src/domain/desk-client.ts";
import type { HttpRequest, HttpResponse } from "../../src/domain/ports.ts";
import { json } from "../support/http.ts";
import { settle } from "../support/platform.ts";
import { renderWith } from "../support/shell.tsx";
import type { Harness } from "../support/shell.tsx";
import { EMPTY_PAGE } from "./fixtures.ts";

const BASE: Readonly<Record<string, unknown>> = Object.freeze({
  "/api/state/shell": { entries: [] },
  "/api/clients": { items: [] },
  "/api/goals": EMPTY_PAGE,
  "/api/sessions": EMPTY_PAGE,
  "/api/events": EMPTY_PAGE,
  "/api/reports": EMPTY_PAGE,
  "/api/jobs": EMPTY_PAGE,
});

export type Answer = (url: URL) => unknown;

export type Routes = Readonly<Record<string, unknown>>;

export class Reply {
  readonly status: number;
  readonly body: unknown;

  constructor(status: number, body: unknown) {
    this.status = status;
    this.body = body;
  }
}

export const reply = (status: number, code: string, message: string): Reply => new Reply(status, { code, message });

const answer = (route: unknown, url: URL): unknown => (typeof route === "function" ? (route as Answer)(url) : route);

const serve =
  (routes: Routes) =>
  (request: HttpRequest): HttpResponse => {
    const url = new URL(request.path, "http://desk.test");
    const body =
      answer(routes[`${request.method} ${url.pathname}`], url) ?? (request.method === "GET" ? BASE[url.pathname] : undefined);
    if (body instanceof Reply) {
      return json(body.status, body.body);
    }
    return body === undefined ? json(404, { code: "NOT_FOUND", message: `no ${request.method} ${request.path}` }) : json(200, body);
  };

export interface Sent {
  readonly method: string;
  readonly path: string;
  readonly body: unknown;
}

export interface ViewBench extends Harness {
  readonly settle: () => Promise<void>;
  readonly find: <T extends Element>(selector: string) => Promise<T>;
  readonly writes: () => readonly Sent[];
}

const FIND_ROUNDS = 20;

export const mountView = async (ui: ReactNode, routes: Routes, accessMode: AccessMode = "control"): Promise<ViewBench> => {
  const harness = renderWith({ accessMode }, ui);
  harness.fake.http.handle(serve(routes));
  const flush = async (): Promise<void> => {
    await act(async () => {
      await settle();
    });
  };
  harness.step(() => {
    harness.fake.sockets.last().open();
    harness.fake.sockets.last().receive({ t: "hello", shell_build: null, access_mode: accessMode });
  });
  await flush();
  const find = async <T extends Element>(selector: string): Promise<T> => {
    for (let round = 0; round < FIND_ROUNDS; round += 1) {
      const found = harness.container.querySelector<T>(selector);
      if (found !== null) {
        return found;
      }
      await flush();
    }
    throw new Error(`nothing matches ${selector} after ${FIND_ROUNDS} rounds: ${harness.container.innerHTML}`);
  };
  return {
    ...harness,
    settle: flush,
    find,
    writes: () =>
      harness.fake.http
        .requests()
        .filter((request) => request.method !== "GET")
        .map((request) => ({
          method: request.method,
          path: request.path,
          body: typeof request.body === "string" ? (JSON.parse(request.body) as unknown) : null,
        })),
  };
};
