import { writeFileSync } from "node:fs";
import { join } from "node:path";
import type { Failure } from "./drive.ts";
import type { ViewportName } from "./pages.ts";

export const VERSIONS = Object.freeze(["v0.1.1-rc", "candidate"] as const);

export type VersionId = (typeof VERSIONS)[number];

export interface Shot {
  readonly status: "ok" | "failed";
  readonly file: string | null;
  readonly failure: Failure | null;
  readonly console: readonly string[];
  readonly steps: readonly string[];
}

export interface Row {
  readonly page: string;
  readonly title: string;
  readonly viewport: ViewportName;
  readonly versions: Readonly<Record<VersionId, Shot>>;
}

export interface Binaries {
  readonly old: string;
  readonly candidate: string;
  readonly agent: string;
}

interface Tally {
  readonly ok: number;
  readonly failed: number;
  readonly console: number;
}

const tally = (rows: readonly Row[], version: VersionId): Tally => ({
  ok: rows.filter((row) => row.versions[version].status === "ok").length,
  failed: rows.filter((row) => row.versions[version].status === "failed").length,
  console: rows.reduce((sum, row) => sum + row.versions[version].console.length, 0),
});

export const clean = (rows: readonly Row[]): boolean =>
  rows.every((row) => VERSIONS.every((version) => row.versions[version].status === "ok" && row.versions[version].console.length === 0));

const PAGE = String.raw`<!doctype html>
<html lang="zh-CN">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>外观对照</title>
<style>
  body { margin: 0; font: 13px/1.5 system-ui, sans-serif; background: #faf9f5; color: #1f1e1d; }
  header { position: sticky; top: 0; z-index: 1; display: flex; flex-wrap: wrap; gap: 12px; align-items: center; padding: 10px 16px; background: #f0eee6; border-bottom: 1px solid #e8e6dc; }
  header h1 { font-size: 15px; margin: 0 12px 0 0; }
  header .tally { color: #5e5d59; }
  select, input { font: inherit; padding: 2px 6px; }
  section { margin: 16px; padding: 12px; background: #fff; border: 1px solid #e8e6dc; border-radius: 8px; }
  section h2 { font-size: 14px; margin: 0 0 8px; }
  section h2 small { font-weight: normal; color: #5e5d59; margin-left: 8px; }
  .pair { display: grid; grid-template-columns: 1fr 1fr; gap: 12px; }
  .side h3 { font-size: 13px; margin: 0 0 4px; }
  .side img { display: block; max-width: 100%; border: 1px solid #e8e6dc; }
  .narrow .side img { max-width: 390px; }
  .bad { color: #b3261e; }
  .badge { display: inline-block; padding: 0 6px; border-radius: 9px; font-size: 12px; margin-left: 6px; }
  .badge.ok { background: #e3f1e5; color: #1e6b33; }
  .badge.failed { background: #fbe3e0; color: #b3261e; }
  .badge.console { background: #fdf0d8; color: #8a5300; }
  pre { white-space: pre-wrap; word-break: break-word; margin: 4px 0; font-size: 12px; background: #faf9f5; padding: 6px; border-radius: 4px; }
  details summary { cursor: pointer; color: #5e5d59; }
</style>
</head>
<body>
<header>
  <h1>外观对照</h1>
  <label>视口 <select id="viewport"><option value="">全部</option><option value="desktop">桌面 1440×900</option><option value="narrow">窄屏 390×844</option></select></label>
  <label>页 <select id="page"><option value="">全部</option></select></label>
  <label><input type="checkbox" id="failed"> 只看有问题的</label>
  <span class="tally" id="tally"></span>
</header>
<main id="rows"></main>
<script>
const data = __DATA__;
const versions = ["v0.1.1-rc", "candidate"];
const byId = (id) => document.getElementById(id);
const make = (tag, props, children) => {
  const element = Object.assign(document.createElement(tag), props ?? {});
  for (const child of children ?? []) element.append(child);
  return element;
};
const troubled = (row) => versions.some((v) => row.versions[v].status !== "ok" || row.versions[v].console.length > 0);
for (const id of [...new Set(data.rows.map((row) => row.page))]) {
  byId("page").append(make("option", { value: id, textContent: id }));
}
byId("tally").textContent = versions.map((v) => v + "：" + data.summary[v].ok + " 成功 / " + data.summary[v].failed + " 失败 / " + data.summary[v].console + " 条控制台问题").join(" · ");
const side = (row, version) => {
  const shot = row.versions[version];
  const children = [make("h3", { textContent: version }, [
    make("span", { className: "badge " + shot.status, textContent: shot.status === "ok" ? "成功" : "失败" }),
    ...(shot.console.length ? [make("span", { className: "badge console", textContent: shot.console.length + " 条控制台问题" })] : []),
  ])];
  if (shot.file !== null) {
    children.push(make("a", { href: shot.file, target: "_blank", rel: "noreferrer" }, [make("img", { src: shot.file, loading: "lazy", alt: version + " " + row.page })]));
  }
  if (shot.failure !== null) {
    children.push(make("pre", { className: "bad", textContent: "第 " + shot.failure.step + " 步「" + shot.failure.action + "」失败：" + shot.failure.reason }));
  }
  if (shot.console.length) {
    children.push(make("pre", { className: "bad", textContent: shot.console.join("\n") }));
  }
  children.push(make("details", {}, [make("summary", { textContent: "步骤" }), make("pre", { textContent: shot.steps.map((s, i) => (i + 1) + ". " + s).join("\n") })]));
  return make("div", { className: "side" }, children);
};
const render = () => {
  const viewport = byId("viewport").value;
  const page = byId("page").value;
  const onlyTroubled = byId("failed").checked;
  byId("rows").replaceChildren(...data.rows
    .filter((row) => (!viewport || row.viewport === viewport) && (!page || row.page === page) && (!onlyTroubled || troubled(row)))
    .map((row) => make("section", { className: row.viewport }, [
      make("h2", { textContent: row.page + " · " + row.viewport }, [make("small", { textContent: row.title })]),
      make("div", { className: "pair" }, versions.map((version) => side(row, version))),
    ])));
};
for (const id of ["viewport", "page", "failed"]) byId(id).addEventListener("change", render);
render();
</script>
</body>
</html>
`;

export const writeReport = (out: string, binaries: Binaries, started: Date, rows: readonly Row[]): void => {
  const report = {
    started_at: started.toISOString(),
    finished_at: new Date().toISOString(),
    binaries,
    summary: { groups: rows.length, "v0.1.1-rc": tally(rows, "v0.1.1-rc"), candidate: tally(rows, "candidate") },
    rows,
  };
  writeFileSync(join(out, "report.json"), `${JSON.stringify(report, null, 2)}\n`);
  const data = JSON.stringify(report).replaceAll("<", "\\u003c");
  writeFileSync(join(out, "index.html"), PAGE.replace("__DATA__", () => data));
};
