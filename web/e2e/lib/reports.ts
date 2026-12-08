import { z } from "zod";
import type { Instance } from "./instance.ts";
import { controlJson, runSteps } from "./sessions.ts";
import type { Turn } from "./sessions.ts";

const ReportList = z.looseObject({
  items: z.array(
    z.looseObject({
      id: z.string(),
      kind: z.enum(["review", "presentation"]),
      latest: z.looseObject({ version: z.number() }).nullable(),
    }),
  ),
});

const Version = z.looseObject({
  version: z.number(),
  state: z.enum(["waiting", "answered", "skipped", "withdrawn"]).nullable(),
  page: z.string(),
  feedback: z.array(z.looseObject({ text: z.string() })),
});

const ReportDetail = z.looseObject({ versions: z.array(Version) });

const Shared = z.looseObject({ path: z.string().nullable() });

export type ReportVersion = z.output<typeof Version>;

export interface PushedReport {
  readonly id: string;
  readonly version: number;
  readonly page: string;
}

export const reportVersion = async (instance: Instance, id: string, version: number): Promise<ReportVersion> => {
  const detail = ReportDetail.parse(
    await controlJson(instance, "GET", `/api/reports/${id}?after_seq=${version - 1}&limit=1`),
  );
  const found = detail.versions.find((item) => item.version === version);
  if (found === undefined) {
    throw new Error(`report ${id} has no version ${version}: ${JSON.stringify(detail.versions)}`);
  }
  return found;
};

export const pushedReport = async (
  instance: Instance,
  sessionId: string,
  kind: "review" | "presentation",
): Promise<PushedReport> => {
  const list = ReportList.parse(await controlJson(instance, "GET", `/api/reports?session_id=${sessionId}&kind=${kind}`));
  const [item] = list.items;
  if (item === undefined || item.latest === null || list.items.length !== 1) {
    throw new Error(`session ${sessionId} should have pushed one ${kind} report: ${JSON.stringify(list.items)}`);
  }
  const version = await reportVersion(instance, item.id, item.latest.version);
  return { id: item.id, version: version.version, page: version.page };
};

export const inFrame = (version: number, expression: string): string =>
  `(() => {
    const frame = document.querySelector('iframe[data-report-frame="${version}"]');
    const doc = frame?.contentDocument ?? null;
    if (doc === null || doc.readyState !== "complete") return null;
    return (${expression})(doc);
  })()`;

export const KIT_WRITES = ".review-composer, .review-skip, .review-submit, .present-feedback";

const scopedFrame = (scope: string, version: number): string =>
  `document.querySelector('${scope} iframe[data-report-frame="${version}"]')`;

export const inScopedFrame = (scope: string, version: number, expression: string): string =>
  `(() => {
    const frame = ${scopedFrame(scope, version)};
    const doc = frame?.contentDocument ?? null;
    if (doc === null || doc.readyState !== "complete" || !doc.defaultView.desk) return null;
    return (${expression})(doc);
  })()`;

export const kitWritesIn = (scope: string, version: number): string =>
  `${scopedFrame(scope, version)}.contentWindow.desk.ready.then(() => ${scopedFrame(scope, version)}.contentDocument.querySelectorAll("${KIT_WRITES}").length)`;

export const clickInFrame = (scope: string, version: number, selector: string): string =>
  inScopedFrame(scope, version, `(doc) => { doc.querySelector('${selector}').click(); return true; }`);

export const typeInFrame = (scope: string, version: number, selector: string, text: string): string =>
  inScopedFrame(
    scope,
    version,
    `(doc) => {
      const box = doc.querySelector("${selector}");
      Object.getOwnPropertyDescriptor(Object.getPrototypeOf(box), "value").set.call(box, ${JSON.stringify(text)});
      box.dispatchEvent(new Event("input", { bubbles: true }));
      return true;
    }`,
  );

export const pushReport = (instance: Instance, session: string, name: "report_review" | "report_present", args: Record<string, unknown>): Promise<Turn> =>
  runSteps(instance, session, [{ mcp_call: { name, arguments: args } }, { end: "end_turn" }]);

export const shareVersion = async (instance: Instance, report: PushedReport): Promise<string> => {
  const shared = Shared.parse(
    await controlJson(instance, "PUT", `/api/reports/${report.id}/versions/${report.version}/share`, { shared: true }),
  );
  if (shared.path === null) {
    throw new Error(`sharing version ${report.version} of report ${report.id} gave no path`);
  }
  return shared.path;
};
