import { Window } from "happy-dom";
import { describe, expect, it, onTestFinished } from "vitest";
import { z } from "zod";
import { createDesk } from "../../report-kit/desk.ts";
import type { Desk, DeskHttp, HttpAnswer } from "../../report-kit/desk.ts";
import type { KitStorage, PageWindow } from "../../report-kit/page.ts";
import { startPresent } from "../../report-kit/present.ts";
import { startReview } from "../../report-kit/review.ts";
import { installDesk } from "../../report-kit/sdk.ts";
import { PRESENT_WORDS, REVIEW_WORDS } from "../../report-kit/words.ts";
import { readContract } from "../support/contracts.ts";

const Mode = z.enum(["control", "readonly", "share"]);
const Kind = z.enum(["review", "presentation"]);
const State = z.enum(["waiting", "answered", "skipped", "withdrawn"]);

const Context = z.strictObject({ mode: Mode, kind: Kind.optional(), state: State.nullable().optional() });

const Responses = z.strictObject({
  capabilities: z.strictObject({ access_mode: z.string() }),
  report: z.strictObject({
    kind: z.string(),
    versions: z.array(z.strictObject({ version: z.number(), state: z.string().nullable() })),
  }),
});

const Call = z.union([
  z.strictObject({ answer: z.string() }),
  z.strictObject({ skip: z.string().nullable() }),
  z.strictObject({ feedback: z.string() }),
]);

const Contract = z.strictObject({
  version: z.literal(1),
  url_cases: z.array(
    z.strictObject({
      id: z.string(),
      url: z.string(),
      expect: z.union([
        z.strictObject({ reportId: z.string().nullable(), version: z.number().nullable(), shared: z.boolean() }),
        z.strictObject({ throws: z.union([z.string(), z.literal(true)]) }),
      ]),
    }),
  ),
  ready_cases: z.array(
    z.strictObject({
      id: z.string(),
      url: z.string(),
      responses: Responses.optional(),
      expect: z.strictObject({
        context: z.record(z.string(), z.unknown()).optional(),
        requests: z.array(z.string()).optional(),
        ready_rejects: z.literal(true).optional(),
        page_alert: z.literal(true).optional(),
      }),
    }),
  ),
  write_cases: z.array(
    z.strictObject({
      id: z.string(),
      context: Context,
      call: Call,
      response: z.strictObject({ status: z.number(), body: z.unknown().optional(), text: z.string().optional() }).optional(),
      expect: z.strictObject({
        request: z
          .strictObject({ method: z.string().optional(), path: z.string().optional(), body: z.record(z.string(), z.unknown()) })
          .optional(),
        rejects: z.literal(true).optional(),
        requests: z.array(z.string()).optional(),
        rejects_with: z.string().optional(),
        rejects_with_contains: z.string().optional(),
      }),
    }),
  ),
  kit_cases: z.array(
    z.strictObject({
      id: z.string(),
      page: z.enum(["review", "present"]),
      markup: z.strictObject({ data_feedback: z.boolean() }).optional(),
      context: Context,
      action: z
        .strictObject({
          type_answer: z.string().optional(),
          submit: z.literal(true).optional(),
          type_feedback: z.string().optional(),
        })
        .optional(),
      expect: z.strictObject({
        composer: z.boolean().optional(),
        frozen: z.boolean().optional(),
        banner_state: State.optional(),
        storage: z.array(z.string()).optional(),
        storage_keys: z.array(z.string()).optional(),
        storage_key_removed: z.string().optional(),
        requests: z.array(z.string()).optional(),
        feedback_box: z.boolean().optional(),
      }),
    }),
  ),
  style_cases: z.array(
    z.strictObject({
      id: z.string(),
      url: z.string().optional(),
      query: z.string(),
      expect: z.strictObject({
        lang: z.enum(["zh", "en"]).optional(),
        stylesheet: z.string().nullable().optional(),
        page_warning: z.boolean().optional(),
      }),
    }),
  ),
});

type ContextCase = z.output<typeof Context>;
type ResponsesCase = z.output<typeof Responses>;

const ORIGIN = "http://desk.invalid";
const REPORT_PAGE = "/api/reports/r_1/versions/2/files/index.html";
const SHARE_PAGE = "/s/abcdefghijklmnopqrstuv/index.html";

const REVIEW_HTML = `<!doctype html><html><head></head><body>
<main class="review">
  <header class="review-head"><h1>Export</h1><p class="review-ask">Pick the export format.</p></header>
  <section class="question" data-id="format">
    <h2>Which format?</h2>
    <div class="choices">
      <label data-value="csv" data-recommended>CSV<small>opens in a spreadsheet</small></label>
      <label data-value="json">JSON<small>keeps nesting</small></label>
    </div>
    <input data-answer="prefix" placeholder="export_">
  </section>
</main>
</body></html>`;

const presentHtml = (feedback: boolean): string => `<!doctype html><html><head></head><body>
<main class="deck">
  <section class="slide"><h1>Exports work</h1><aside class="notes">Say why.</aside></section>
  <section class="slide"${feedback ? " data-feedback" : ""}><h2>Tell me more</h2></section>
</main>
</body></html>`;

const json = (status: number, body: unknown): HttpAnswer => ({ status, text: JSON.stringify(body) });

const reportBody = (report: ResponsesCase["report"]): unknown => ({
  seq: 1,
  id: "r_1",
  kind: report.kind,
  workflow_id: "w_1",
  session_id: "s_1",
  goal_id: "g_1",
  name: "export format",
  waiting: report.versions.some((entry) => entry.state === "waiting"),
  version_count: 3,
  versions: report.versions.map((entry) => ({
    version: entry.version,
    title: "Export",
    session: "s_1",
    role: null,
    state: entry.state,
    at: 1_000,
    answer: null,
    withdrawn_reason: entry.state === "withdrawn" ? "asked again" : null,
    resolved_at: entry.state === null || entry.state === "waiting" ? null : 2_000,
    feedback: [],
    entry: "index.html",
    page: `/api/reports/r_1/versions/${entry.version}/files/index.html`,
    question: false,
    share: { shared: false, url: null },
  })),
  has_more: false,
});

const responsesFor = (context: ContextCase): ResponsesCase => ({
  capabilities: { access_mode: context.mode },
  report: { kind: context.kind ?? "review", versions: [{ version: 2, state: context.state ?? null }] },
});

interface Sent {
  readonly line: string;
  readonly method: string;
  readonly path: string;
  readonly body: unknown;
}

interface FakeHttp {
  readonly port: DeskHttp;
  readonly sent: () => readonly Sent[];
  readonly lines: () => string[];
  readonly clear: () => void;
}

const RECEIPT = Object.freeze({ report_id: "r_1", version: 2, session_id: "s_1", turn_id: "t_1" });

const fakeHttp = (responses: ResponsesCase, write: HttpAnswer = json(200, RECEIPT)): FakeHttp => {
  const sent: Sent[] = [];
  const port: DeskHttp = (method, path, body) => {
    const parsed: unknown = body === null ? null : JSON.parse(body);
    sent.push({ line: `${method} ${path}`, method, path, body: parsed });
    if (method === "POST") {
      return Promise.resolve(write);
    }
    if (path === "/api/capabilities") {
      return Promise.resolve(json(200, responses.capabilities));
    }
    if (path.startsWith("/api/reports/")) {
      return Promise.resolve(json(200, reportBody(responses.report)));
    }
    return Promise.resolve(json(404, { code: "NOT_FOUND", message: path }));
  };
  return {
    port,
    sent: () => [...sent],
    lines: () => sent.map((item) => item.line),
    clear: () => {
      sent.length = 0;
    },
  };
};

interface FakeStorage {
  readonly port: KitStorage;
  readonly log: () => string[];
  readonly keys: () => string[];
}

const fakeStorage = (): FakeStorage => {
  const items = new Map<string, string>();
  const log: { readonly op: string; readonly key: string }[] = [];
  return {
    port: {
      get: (key) => {
        log.push({ op: "get", key });
        return items.get(key) ?? null;
      },
      set: (key, value) => {
        log.push({ op: "set", key });
        items.set(key, value);
      },
      remove: (key) => {
        log.push({ op: "remove", key });
        items.delete(key);
      },
    },
    log: () => log.map((item) => `${item.op} ${item.key}`),
    keys: () => [...new Set(log.map((item) => item.key))],
  };
};

const openPage = (path: string, html: string): PageWindow => {
  const page = new Window({ url: `${ORIGIN}${path}` });
  onTestFinished(() => page.happyDOM.close());
  page.document.write(html);
  return page as unknown as PageWindow;
};

const flush = (): Promise<void> =>
  new Promise((resolve) => {
    setImmediate(resolve);
  });

const pathOf = (context: ContextCase): string => (context.mode === "share" ? SHARE_PAGE : REPORT_PAGE);

const failureOf = async (promise: Promise<unknown>): Promise<string | null> =>
  promise.then(
    () => null,
    (error: unknown) => (error instanceof Error ? error.message : String(error)),
  );

const invoke = (desk: Desk, call: z.output<typeof Call>): Promise<unknown> => {
  if ("answer" in call) {
    return desk.answer(call.answer);
  }
  if ("skip" in call) {
    return call.skip === null ? desk.skip() : desk.skip(call.skip);
  }
  return desk.feedback(call.feedback);
};

const disabled = (page: PageWindow, selector: string): boolean[] =>
  [...page.document.querySelectorAll<HTMLInputElement>(selector)].map((input) => input.disabled);

const type = (page: PageWindow, selector: string, value: string): void => {
  const box = page.document.querySelector<HTMLTextAreaElement>(selector);
  if (box === null) {
    throw new Error(`${selector} is not on the page`);
  }
  box.value = value;
  box.dispatchEvent(new page.Event("input", { bubbles: true }));
};

interface Kit {
  readonly page: PageWindow;
  readonly http: FakeHttp;
  readonly storage: FakeStorage;
}

const loadKit = async (kit: "review" | "present", path: string, context: ContextCase, feedback = true): Promise<Kit> => {
  const page = openPage(path, kit === "review" ? REVIEW_HTML : presentHtml(feedback));
  const http = fakeHttp(responsesFor(context));
  const storage = fakeStorage();
  installDesk(page, http.port);
  const env = { window: page, storage: storage.port, icon: `${ORIGIN}/plugins/shell/static/kit/${kit}.svg` };
  if (kit === "review") {
    startReview(env);
  } else {
    startPresent(env);
  }
  await flush();
  return { page, http, storage };
};

describe("contract_web_report_kit", () => {
  const contract = readContract("web/report-kit.yaml", Contract);

  for (const item of contract.url_cases) {
    it(`contract_web_report_kit_url_${item.id}`, async () => {
      const http = fakeHttp(responsesFor({ mode: "control", kind: "review", state: "waiting" }));
      const expected = item.expect;
      if ("throws" in expected) {
        const create = (): Desk => createDesk(`${ORIGIN}${item.url}`, http.port);
        if (expected.throws === true) {
          expect(create).toThrow();
        } else {
          expect(create).toThrow(expected.throws);
        }
        expect(http.lines()).toEqual([]);
        return;
      }
      const desk = createDesk(`${ORIGIN}${item.url}`, http.port);
      expect({ reportId: desk.reportId, version: desk.version, shared: desk.shared }).toEqual(expected);
      expect(Object.isFrozen(desk)).toBe(true);
      await desk.ready;
    });
  }

  for (const item of contract.ready_cases) {
    it(`contract_web_report_kit_ready_${item.id}`, async () => {
      const page = openPage(item.url, "<!doctype html><html><head></head><body><main></main></body></html>");
      const http = fakeHttp(item.responses ?? responsesFor({ mode: "control", kind: "review", state: "waiting" }));
      const desk = installDesk(page, http.port);
      expect(page.desk).toBe(desk);
      const failure = await failureOf(desk.ready);
      await flush();
      if (item.expect.ready_rejects === true) {
        expect(failure).not.toBeNull();
      } else {
        expect(failure).toBeNull();
        const context = await desk.ready;
        expect(Object.isFrozen(context)).toBe(true);
        expect({ ...context, shared: desk.shared }).toMatchObject(item.expect.context ?? {});
      }
      if (item.expect.requests !== undefined) {
        expect([...http.lines()].sort()).toEqual([...item.expect.requests].sort());
      }
      const alert = page.document.querySelector(".kit-error[role=alert]");
      if (item.expect.ready_rejects === true) {
        expect(alert?.textContent).toBe(failure);
      } else {
        expect(alert).toBeNull();
      }
      if (item.expect.page_alert === true) {
        expect(alert).not.toBeNull();
      }
    });
  }

  for (const item of contract.write_cases) {
    it(`contract_web_report_kit_write_${item.id}`, async () => {
      const write =
        item.response === undefined
          ? undefined
          : item.response.text === undefined
            ? json(item.response.status, item.response.body)
            : { status: item.response.status, text: item.response.text };
      const http = fakeHttp(responsesFor(item.context), write);
      const desk = createDesk(`${ORIGIN}${pathOf(item.context)}`, http.port);
      await desk.ready;
      http.clear();
      const failure = await failureOf(invoke(desk, item.call));
      const expected = item.expect;
      if (expected.rejects === true) {
        expect(failure).not.toBeNull();
      }
      if (expected.requests !== undefined) {
        expect(http.lines()).toEqual(expected.requests);
      }
      if (expected.rejects_with !== undefined) {
        expect(failure).toBe(expected.rejects_with);
      }
      if (expected.rejects_with_contains !== undefined) {
        expect(failure).toContain(expected.rejects_with_contains);
      }
      if (expected.request !== undefined) {
        expect(failure).toBeNull();
        const sent = http.sent();
        expect(sent).toHaveLength(1);
        expect(sent[0]).toMatchObject(expected.request);
      }
    });
  }

  for (const item of contract.kit_cases) {
    it(`contract_web_report_kit_kit_${item.id}`, async () => {
      const { page, http, storage } = await loadKit(item.page, pathOf(item.context), item.context, item.markup?.data_feedback);
      const doc = page.document;
      if (item.action?.type_answer !== undefined) {
        type(page, ".review-note", item.action.type_answer);
      }
      if (item.action?.type_feedback !== undefined) {
        type(page, ".present-feedback textarea", item.action.type_feedback);
      }
      if (item.action?.submit === true) {
        doc.querySelector<HTMLButtonElement>(".review-submit")?.click();
        await flush();
      }
      const expected = item.expect;
      if (expected.composer !== undefined) {
        expect(doc.querySelector(".review-composer") !== null).toBe(expected.composer);
      }
      if (expected.frozen !== undefined) {
        const states = disabled(page, ".choices input, .review-note, [data-answer]");
        expect(states.length).toBeGreaterThan(0);
        expect(states.every((off) => off)).toBe(expected.frozen);
      }
      if (expected.banner_state !== undefined) {
        expect(doc.querySelector(".review-banner")?.getAttribute("data-state")).toBe(expected.banner_state);
      }
      if (expected.feedback_box !== undefined) {
        expect(doc.querySelector(".present-feedback textarea") !== null).toBe(expected.feedback_box);
      }
      if (expected.storage !== undefined) {
        expect(storage.log()).toEqual(expected.storage);
      }
      if (expected.storage_keys !== undefined) {
        expect(storage.keys()).toEqual(expected.storage_keys);
      }
      if (expected.storage_key_removed !== undefined) {
        expect(storage.log()).toContain(`remove ${expected.storage_key_removed}`);
        expect(http.lines()).toContain("POST /api/reports/r_1/answer");
      }
      if (expected.requests !== undefined) {
        expect(http.lines()).toEqual(expected.requests);
      }
    });
  }

  for (const item of contract.style_cases) {
    for (const kit of ["review", "present"] as const) {
      it(`contract_web_report_kit_style_${item.id}_${kit}`, async () => {
        const path = `${item.url ?? REPORT_PAGE}${item.query}`;
        const context: ContextCase =
          item.url === undefined
            ? { mode: "control", kind: kit === "review" ? "review" : "presentation", state: kit === "review" ? "waiting" : null }
            : { mode: "share" };
        const { page } = await loadKit(kit, path, context);
        const doc = page.document;
        const expected = item.expect;
        if (expected.lang !== undefined) {
          const placeholder =
            kit === "review"
              ? doc.querySelector<HTMLTextAreaElement>(".review-note")?.placeholder
              : doc.querySelector<HTMLTextAreaElement>(".present-feedback textarea")?.placeholder;
          expect(placeholder).toBe(kit === "review" ? REVIEW_WORDS[expected.lang].note : PRESENT_WORDS[expected.lang].feedback);
        }
        if (expected.stylesheet !== undefined) {
          const sheets = [...doc.querySelectorAll("link[rel=stylesheet]")].map((link) => link.getAttribute("href"));
          expect(sheets).toEqual(expected.stylesheet === null ? [] : [expected.stylesheet]);
        }
        if (expected.page_warning !== undefined) {
          expect(doc.querySelector(".kit-warning") !== null).toBe(expected.page_warning);
        }
      });
    }
  }
});
