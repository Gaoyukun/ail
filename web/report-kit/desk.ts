export type Mode = "control" | "readonly" | "share";

export type ReportKind = "review" | "presentation";

export type ReviewState = "waiting" | "answered" | "skipped" | "withdrawn";

export interface DeskContext {
  readonly mode: Mode;
  readonly readonly: boolean;
  readonly kind: ReportKind | null;
  readonly name: string | null;
  readonly workflowId: string | null;
  readonly sessionId: string | null;
  readonly state: ReviewState | null;
  readonly resolvedAt: number | null;
  readonly withdrawnReason: string | null;
}

export interface Receipt {
  readonly report_id: string;
  readonly version: number;
  readonly session_id: string;
  readonly turn_id: string | null;
}

export interface Desk {
  readonly reportId: string | null;
  readonly version: number | null;
  readonly shared: boolean;
  readonly ready: Promise<DeskContext>;
  readonly answer: (text: string) => Promise<Receipt>;
  readonly skip: (reason?: string | null) => Promise<Receipt>;
  readonly feedback: (text: string) => Promise<Receipt>;
}

export interface HttpAnswer {
  readonly status: number;
  readonly text: string;
}

export type DeskHttp = (method: "GET" | "POST", path: string, body: string | null) => Promise<HttpAnswer>;

declare global {
  interface Window {
    desk?: Desk;
  }
}

const REPORT_PAGE = /^\/api\/reports\/([^/]+)\/versions\/([1-9]\d*)\/files\/./;
const SHARE_PAGE = /^\/s\/[A-Za-z0-9_-]{22}\/./;
const STATES: readonly ReviewState[] = Object.freeze(["waiting", "answered", "skipped", "withdrawn"]);

type Fields = Readonly<Record<string, unknown>>;

const show = (value: unknown): string => JSON.stringify(value) ?? String(value);

const fields = (value: unknown, what: string): Fields => {
  if (typeof value !== "object" || value === null || Array.isArray(value)) {
    throw new Error(`aiL SDK: ${what} is not an object: ${show(value)}`);
  }
  return value as Fields;
};

const text = (record: Fields, key: string, what: string): string => {
  const value = record[key];
  if (typeof value !== "string") {
    throw new Error(`aiL SDK: ${what}.${key} is not a string: ${show(value)}`);
  }
  return value;
};

const textOrNull = (record: Fields, key: string, what: string): string | null =>
  record[key] === null ? null : text(record, key, what);

const numberOrNull = (record: Fields, key: string, what: string): number | null => {
  const value = record[key];
  if (value !== null && typeof value !== "number") {
    throw new Error(`aiL SDK: ${what}.${key} is not a number or null: ${show(value)}`);
  }
  return value;
};

const failure = (what: string, answer: HttpAnswer): Error => {
  let body: unknown = null;
  try {
    body = JSON.parse(answer.text);
  } catch {
    return new Error(`HTTP ${answer.status}: ${what} answered ${answer.text.slice(0, 300)}`);
  }
  if (typeof body === "object" && body !== null && "code" in body && "message" in body) {
    const { code, message } = body;
    if (typeof code === "string" && typeof message === "string") {
      return new Error(`${code}: ${message}`);
    }
  }
  return new Error(`HTTP ${answer.status}: ${what} answered ${answer.text.slice(0, 300)}`);
};

const call = async (http: DeskHttp, method: "GET" | "POST", path: string, body: unknown): Promise<unknown> => {
  const what = `${method} ${path}`;
  const answer = await http(method, path, body === null ? null : JSON.stringify(body));
  if (answer.status !== 200) {
    throw failure(what, answer);
  }
  try {
    const parsed: unknown = JSON.parse(answer.text);
    return parsed;
  } catch {
    throw new Error(`aiL SDK: ${what} answered 200 with a body that is not JSON: ${answer.text.slice(0, 300)}`);
  }
};

const SHARE_CONTEXT: DeskContext = Object.freeze({
  mode: "share",
  readonly: true,
  kind: null,
  name: null,
  workflowId: null,
  sessionId: null,
  state: null,
  resolvedAt: null,
  withdrawnReason: null,
});

const accessMode = (body: unknown): "control" | "readonly" => {
  const mode = fields(body, "GET /api/capabilities")["access_mode"];
  if (mode !== "control" && mode !== "readonly") {
    throw new Error(`aiL SDK: GET /api/capabilities gave access_mode ${show(mode)}, not control or readonly`);
  }
  return mode;
};

const reportContext = (body: unknown, mode: "control" | "readonly", reportId: string, version: number): DeskContext => {
  const what = `GET /api/reports/${reportId}`;
  const report = fields(body, what);
  const kind = report["kind"];
  if (kind !== "review" && kind !== "presentation") {
    throw new Error(`aiL SDK: ${what} gave kind ${show(kind)}, not review or presentation`);
  }
  const versions = report["versions"];
  if (!Array.isArray(versions)) {
    throw new Error(`aiL SDK: ${what} has no versions list: ${show(versions)}`);
  }
  const entries = versions.map((entry: unknown) => fields(entry, `${what} version`));
  const [entry] = entries;
  if (entries.length !== 1 || entry === undefined || entry["version"] !== version) {
    throw new Error(
      `aiL SDK: version ${version} of report ${reportId} is not there: ${what} listed versions ${show(entries.map((item) => item["version"]))}`,
    );
  }
  const state = entry["state"];
  const fits = kind === "review" ? STATES.some((known) => known === state) : state === null;
  if (!fits) {
    throw new Error(`aiL SDK: version ${version} of ${kind} report ${reportId} has state ${show(state)}`);
  }
  const versionWhat = `${what} version ${version}`;
  return Object.freeze({
    mode,
    readonly: mode === "readonly",
    kind,
    name: text(report, "name", what),
    workflowId: textOrNull(report, "workflow_id", what),
    sessionId: textOrNull(report, "session_id", what),
    state: state as ReviewState | null,
    resolvedAt: numberOrNull(entry, "resolved_at", versionWhat),
    withdrawnReason: textOrNull(entry, "withdrawn_reason", versionWhat),
  });
};

const receiptOf = (body: unknown, what: string): Receipt => {
  const record = fields(body, what);
  const version = record["version"];
  if (typeof version !== "number") {
    throw new Error(`aiL SDK: ${what}.version is not a number: ${show(version)}`);
  }
  return Object.freeze({
    report_id: text(record, "report_id", what),
    version,
    session_id: text(record, "session_id", what),
    turn_id: textOrNull(record, "turn_id", what),
  });
};

const refuse = (message: string): Promise<never> => Promise.reject(new Error(`aiL SDK: ${message}`));

export const createDesk = (href: string, http: DeskHttp): Desk => {
  const path = new URL(href).pathname;
  const page = REPORT_PAGE.exec(path);
  if (page === null && !SHARE_PAGE.test(path)) {
    throw new Error(`aiL SDK: page is not served as a Desk report or shared report: ${path}`);
  }
  const reportId = page?.[1] === undefined ? null : decodeURIComponent(page[1]);
  const version = page?.[2] === undefined ? null : Number(page[2]);

  const load = async (id: string, number: number): Promise<DeskContext> => {
    const [report, capabilities] = await Promise.all([
      call(http, "GET", `/api/reports/${encodeURIComponent(id)}?after_seq=${number - 1}&limit=1`, null),
      call(http, "GET", "/api/capabilities", null),
    ]);
    return reportContext(report, accessMode(capabilities), id, number);
  };
  const ready = reportId === null || version === null ? Promise.resolve(SHARE_CONTEXT) : load(reportId, version);

  const write = async (route: "answer" | "skip" | "feedback", kind: ReportKind, body: Fields): Promise<Receipt> => {
    const context = await ready;
    if (reportId === null || context.mode !== "control") {
      return refuse(`${route} is only possible on the control plane; this page is on the ${context.mode} plane`);
    }
    if (context.kind !== kind) {
      return refuse(`${route} is for a ${kind} report; report ${reportId} is a ${context.kind ?? "shared page"}`);
    }
    const path = `/api/reports/${encodeURIComponent(reportId)}/${route}`;
    return receiptOf(await call(http, "POST", path, { version, ...body }), `POST ${path}`);
  };

  const answer = async (value: string): Promise<Receipt> => {
    await ready;
    if (typeof value !== "string" || value.trim() === "") {
      return refuse(`answer needs a non-empty text, got ${show(value)}`);
    }
    return write("answer", "review", { answer: value });
  };
  const skip = async (reason: string | null = null): Promise<Receipt> => {
    await ready;
    if (reason !== null && typeof reason !== "string") {
      return refuse(`skip takes a text or nothing as its reason, got ${show(reason)}`);
    }
    const said = reason?.trim() ?? "";
    return write("skip", "review", { reason: said === "" ? null : said });
  };
  const feedback = async (value: string): Promise<Receipt> => {
    await ready;
    if (typeof value !== "string" || value.trim() === "") {
      return refuse(`feedback needs a non-empty text, got ${show(value)}`);
    }
    return write("feedback", "presentation", { text: value });
  };

  return Object.freeze({ reportId, version, shared: reportId === null, ready, answer, skip, feedback });
};
