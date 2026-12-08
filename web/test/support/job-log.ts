import type { HttpRequest, HttpResponse } from "../../src/domain/ports.ts";
import { json } from "./http.ts";

export const LOG_PAGE_BYTES = 64 * 1024;

const NEWLINE = 0x0a;

const forward = (chunk: Uint8Array, lines: number, atEnd: boolean): number => {
  let seen = 0;
  for (const [index, byte] of chunk.entries()) {
    if (byte === NEWLINE) {
      seen += 1;
      if (seen === lines) {
        return index + 1;
      }
    }
  }
  if (atEnd) {
    return chunk.length;
  }
  const lastBreak = chunk.lastIndexOf(NEWLINE);
  return lastBreak < 0 ? chunk.length : lastBreak + 1;
};

const backward = (chunk: Uint8Array, lines: number, cut: boolean): number => {
  const body = chunk.at(-1) === NEWLINE ? chunk.subarray(0, -1) : chunk;
  let seen = 0;
  for (let index = body.length - 1; index >= 0; index -= 1) {
    if (body[index] === NEWLINE) {
      seen += 1;
      if (seen === lines) {
        return index + 1;
      }
    }
  }
  if (!cut) {
    return 0;
  }
  const firstBreak = body.indexOf(NEWLINE);
  return firstBreak < 0 ? 0 : firstBreak + 1;
};

export interface LogServer {
  readonly append: (text: string) => void;
  readonly replace: (text: string) => void;
  readonly end: (state: "exited" | "killed" | "lost") => void;
  readonly bytes: () => number;
  readonly answer: (request: HttpRequest) => HttpResponse | null;
}

export const createLogServer = (jobId: string, initial: string): LogServer => {
  const encoder = new TextEncoder();
  let bytes = encoder.encode(initial);
  let state = "running";
  const path = `/api/jobs/${jobId}/log`;
  return Object.freeze({
    append: (text: string) => {
      const more = encoder.encode(text);
      const next = new Uint8Array(bytes.length + more.length);
      next.set(bytes);
      next.set(more, bytes.length);
      bytes = next;
    },
    replace: (text: string) => {
      bytes = encoder.encode(text);
    },
    end: (next: "exited" | "killed" | "lost") => {
      state = next;
    },
    bytes: () => bytes.length,
    answer: (request: HttpRequest) => {
      const url = new URL(request.path, "http://desk.test");
      if (request.method !== "GET" || url.pathname !== path) {
        return null;
      }
      const lines = Number(url.searchParams.get("limit") ?? "50");
      const offsetParam = url.searchParams.get("offset");
      const size = bytes.length;
      let start: number;
      let end: number;
      if (offsetParam === null) {
        const from = Math.max(0, size - LOG_PAGE_BYTES);
        start = from + backward(bytes.subarray(from), lines, from > 0);
        end = size;
      } else {
        start = Number(offsetParam);
        if (start > size) {
          return json(400, { code: "INVALID_ARGUMENT", message: `offset ${start} is past the end of the log at ${size} bytes` });
        }
        const chunk = bytes.subarray(start, Math.min(size, start + LOG_PAGE_BYTES));
        end = start + forward(chunk, lines, start + chunk.length === size);
      }
      return json(200, {
        id: jobId,
        state,
        log_path: `job-logs/${jobId}.log`,
        log_bytes: size,
        offset: start,
        next_offset: end,
        has_more: end < size,
        text: new TextDecoder().decode(bytes.subarray(start, end)),
      });
    },
  });
};
