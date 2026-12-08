import type { HttpRequest, HttpResponse, Platform } from "../../src/domain/ports.ts";

export type HttpHandler = (request: HttpRequest) => HttpResponse | Promise<HttpResponse>;

export interface FakeHttp {
  readonly port: Platform["http"];
  readonly requests: () => readonly HttpRequest[];
  readonly paths: () => string[];
  readonly aborted: () => string[];
  readonly clear: () => void;
  readonly handle: (handler: HttpHandler) => void;
}

export const json = (status: number, body: unknown): HttpResponse => ({ status, text: JSON.stringify(body) });

const abortable = (request: HttpRequest, answer: Promise<HttpResponse>, onAbort: () => void): Promise<HttpResponse> => {
  const signal = request.signal;
  if (signal === null) {
    return answer;
  }
  const { promise, resolve, reject } = Promise.withResolvers<HttpResponse>();
  const abort = (): void => {
    onAbort();
    reject(new DOMException(`${request.method} ${request.path} aborted`, "AbortError"));
  };
  if (signal.aborted) {
    abort();
    return promise;
  }
  signal.addEventListener("abort", abort, { once: true });
  answer.then(
    (response) => {
      signal.removeEventListener("abort", abort);
      resolve(response);
    },
    (error: unknown) => {
      signal.removeEventListener("abort", abort);
      reject(error instanceof Error ? error : new Error(String(error)));
    },
  );
  return promise;
};

export const createFakeHttp = (): FakeHttp => {
  const requests: HttpRequest[] = [];
  const aborted: string[] = [];
  let handler: HttpHandler = () => json(200, {});

  const port = (request: HttpRequest): Promise<HttpResponse> => {
    requests.push(request);
    const answer = Promise.resolve().then(() => handler(request));
    return abortable(request, answer, () => aborted.push(request.path));
  };

  return Object.freeze({
    port,
    requests: () => [...requests],
    paths: () => requests.map((request) => request.path),
    aborted: () => [...aborted],
    clear: () => {
      requests.length = 0;
      aborted.length = 0;
    },
    handle: (next: HttpHandler) => {
      handler = next;
    },
  });
};
