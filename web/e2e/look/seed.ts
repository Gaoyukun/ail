import { mkdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { z } from "zod";
import { commitRepo, controlOk, joinClient, mockHarnessEnv, processGroup, startDaemon, startDesk, writeMockScenario } from "../lib/instance.ts";
import type { ClientDirs, Desk } from "../lib/instance.ts";
import { runMessage, runSteps, waitForTurn } from "../lib/sessions.ts";
import { poll } from "../lib/time.ts";
import {
  ANSWERED_REVIEW,
  BLOCKED_WORKFLOW,
  CHAT_CLIENT,
  CLIENTS,
  DONE_PLAYBOOKS,
  EPIC_TITLE,
  MAIN_CLIENT,
  PRESENTATION,
  QUESTION_REVIEW,
  REVIEW_WORKFLOW,
  WAITING_REVIEW,
} from "./fixture.ts";

const WAIT_MS = 60_000;

const GoalCreated = z.looseObject({ goal_id: z.string(), workflow_ids: z.array(z.string()), session_ids: z.array(z.string()) });
const GoalDetail = z.looseObject({
  state: z.string(),
  workflows: z.array(z.looseObject({ id: z.string(), title: z.string(), verified: z.boolean().optional() })),
});
const WorkflowDetail = z.looseObject({ id: z.string(), state: z.string(), sessions: z.array(z.looseObject({ id: z.string() })) });
const SessionCreated = z.looseObject({ session_id: z.string() });
const SessionAlive = z.looseObject({ process_alive: z.boolean() });
const Items = <T extends z.ZodType>(item: T) => z.looseObject({ items: z.array(item) });
const Event = z.looseObject({ id: z.number(), state: z.string(), summary: z.string() });
const Report = z.looseObject({
  id: z.string(),
  kind: z.string(),
  workflow_id: z.string().nullable(),
  latest: z.looseObject({ version: z.number() }),
});
const Job = z.looseObject({ id: z.string(), state: z.string() });

export const clientDirs = (root: string, name: string): ClientDirs => ({
  name,
  stateDir: join(root, "clients", name, "state"),
  projectsDir: join(root, "clients", name, "projects"),
});

const report = (fields: Readonly<Record<string, unknown>>): string => `\n\n\`\`\`ail-report\n${JSON.stringify(fields)}\n\`\`\``;

const pluginYaml = (node: string): string =>
  [
    "version: 1",
    "roles:",
    "  - name: step",
    "    executor: script",
    `    script: {mode: exit_code, argv: [${JSON.stringify(node)}, '{plugin}/scripts/step.mjs'], timeout_s: 60}`,
    "    permissions: []",
    "  - name: explorer",
    "    prompt: prompts/explorer.md",
    "    permissions: [workspace_read, report_review, report_present, observe_board, observe_detail]",
    "  - name: coder",
    "    prompt: prompts/coder.md",
    "    permissions: [workspace_read, workspace_write, report_review, report_present, observe_board, observe_detail]",
    "  - name: reviewer",
    "    prompt: prompts/reviewer.md",
    "    permissions: [workspace_read, observe_board, observe_detail]",
    "workflows:",
    "  - name: script-flow",
    "    role_class: worker",
    "    graph: execute",
    "    closing_mode: none",
    "    budget_exempt: true",
    "    chain:",
    "      - {node: run, role: step}",
    "  - name: explore-task",
    "    role_class: worker",
    "    graph: explore",
    "    closing_mode: none",
    "    chain:",
    "      - {node: investigate, role: explorer}",
    "  - name: exec-quick",
    "    role_class: worker",
    "    graph: execute",
    "    closing_mode: none",
    "    chain:",
    "      - {node: implement, role: coder}",
    "  - name: exec-chain",
    "    role_class: worker",
    "    graph: execute",
    "    closing_mode: none",
    "    chain:",
    "      - {node: implement, role: coder}",
    "      - {node: review, role: reviewer, rollback_to: implement, max_rounds: 2}",
    "goals:",
    "  - name: two-step",
    "    input_schema:",
    "      type: object",
    "      properties:",
    "        profile: {type: string, enum: [fast, full], default: fast, description: 检查档位}",
    "      additionalProperties: false",
    "    nodes:",
    "      - {id: n1, workflow: script-flow}",
    "      - {id: n2, workflow: script-flow, depends_on: [n1]}",
    "",
  ].join("\n");

const shortcut = (name: string, project: string, output: string): string =>
  `  - {name: ${name}, project: ${project}, argv: [${[process.execPath, "-e", `process.stdout.write(${JSON.stringify(output)})`].map((arg) => JSON.stringify(arg)).join(", ")}], timeout_s: 60}`;

const mainYaml = (toolsRemote: string): string =>
  [
    "version: 1",
    "projects:",
    "  - {name: main, kind: main}",
    `  - {name: tools, kind: plugin, remote: ${JSON.stringify(toolsRemote.replaceAll("\\", "/"))}}`,
    `  - {name: app, kind: repo, client: ${MAIN_CLIENT}}`,
    `  - {name: site, kind: repo, client: ${CHAT_CLIENT}}`,
    "shortcuts:",
    shortcut("check-status", "main", "workspace clean: 0 errors\n"),
    shortcut("run-smoke", "app", "smoke checks passed: 12/12\n"),
    "",
  ].join("\n");

const REVIEW_HTML = `<!doctype html>
<html lang="zh-CN">
<head>
<meta charset="utf-8">
<title>${WAITING_REVIEW}</title>
<link rel="stylesheet" href="/plugins/shell/static/kit/review.css">
</head>
<body>
<main class="review">
  <header class="review-head">
    <h1>${WAITING_REVIEW}</h1>
    <p class="review-ask">确认经典三栏看板在新架构上的读接口策略，决定后续是否补批量读接口。</p>
  </header>
  <section class="question" data-id="board-read">
    <h2>看板卡片所需的 Goal 详情如何读取？</h2>
    <div class="choices">
      <label data-value="batch" data-recommended>新增批量快照读接口<small>单次请求返回卡片所需字段，避免 N+1 推送重读</small></label>
      <label data-value="per-goal">沿用逐 Goal 拉取<small>改动小，但活跃 Goal 较多时每次推送触发多次请求</small></label>
    </div>
  </section>
  <section class="question" data-id="right-panels">
    <h2>新增的右栏面板如何融入？</h2>
    <div class="choices" data-multiple>
      <label data-value="clients-in-config" data-recommended>Clients 放回配置页「机器」分区<small>保持右栏 5 个经典页签整洁</small></label>
      <label data-value="telemetry-standalone">Telemetry 保持独立页入口<small>避免右栏窄列塞下宽表与瀑布图</small></label>
      <label data-value="keep-right-tabs">保留部分面板为右栏页签<small>按需增补到右栏顶行切换条</small></label>
    </div>
  </section>
</main>
<script src="/plugins/shell/static/sdk.js"></script>
<script src="/plugins/shell/static/kit/review.js"></script>
</body>
</html>
`;

const PRESENTATION_HTML = `<!doctype html>
<html lang="zh-CN">
<head>
<meta charset="utf-8">
<title>${PRESENTATION}</title>
<link rel="stylesheet" href="/plugins/shell/static/kit/present.css">
</head>
<body>
<main class="deck">
  <section class="slide" data-chapter="概览">
    <h1>${PRESENTATION}</h1>
    <p>对比两版在桌面（1440×900）与窄屏（390×844）下的三栏外壳、页签模型与视图细节。</p>
    <ul>
      <li>基准：经典工作台</li>
      <li>候选：新前端架构上的还原</li>
      <li>验证方式：同造数双版本自动截图对照</li>
    </ul>
  </section>
  <section class="slide" data-chapter="三栏结构">
    <h2>三栏与导航模型</h2>
    <p>固定按类页签、双行统一顶栏与单选右栏页签。</p>
  </section>
  <section class="slide" data-chapter="结论" data-feedback>
    <h2>结论与下一步</h2>
    <p>两版共用同一份造数，可对任意新构建重跑截图对照。</p>
  </section>
</main>
<script src="/plugins/shell/static/sdk.js"></script>
<script src="/plugins/shell/static/kit/present.js"></script>
</body>
</html>
`;

const QUESTION_CARD = {
  title: QUESTION_REVIEW,
  ask: "在动手改造工作台前，请确认第一批还原的视觉边界与新增功能的入口位置。",
  question: "中栏页签模型优先采用哪种还原策略？",
  options: [
    { name: "完整还原按类固定页签 + 会话二级分栏", effect: "交互与经典工作台一致，需改造 Workspace 与导航契约" },
    { name: "保留按对象多页签，仅还原视觉皮肤", effect: "改动范围小，但与原版按类切换习惯不同" },
  ],
  recommend: "完整还原按类固定页签 + 会话二级分栏",
  reason: "要求同时对齐视觉细节、三栏结构与交互方式",
  evidence: ["固定 5 类页签避免页签栏爆炸", "二级子页签支持会话钉选与左右分栏"],
} as const;

const ANSWERED_CARD = {
  title: ANSWERED_REVIEW,
  ask: "确认新版 theme.css 是否沿用暖纸色板。",
  question: "是否直接复用现有 --desk-* 语义变量？",
  options: [
    { name: "复用现有 --desk-* 色板", effect: "保持暖纸 #faf9f5 与橙色主强调 #d97757 一致" },
    { name: "另建新变量表", effect: "增加报告组件与外壳的维护成本" },
  ],
  recommend: "复用现有 --desk-* 色板",
  reason: "两版 theme.css 基础变量值完全一致",
} as const;

const USER_PERMISSIONS: readonly string[] = Object.freeze([
  "workspace_read",
  "workspace_write",
  "report_review",
  "report_present",
  "observe_board",
  "observe_detail",
  "observe_catalog",
]);

const LOG_SCRIPT =
  process.platform === "win32"
    ? "1..120 | ForEach-Object { '[{0:D3}] verify check line for the look job log' -f $_ }"
    : 'for i in $(seq -w 1 120); do echo "[$i] verify check line for the look job log"; done';

const turn = (thought: string, used: number, message: string, input: number, output: number): readonly unknown[] => [
  { agent_thought_chunk: thought },
  { context_usage: { used, size: 200000 } },
  { agent_message_chunk: message },
  { end: "end_turn", usage: { inputTokens: input, outputTokens: output } },
];

interface Seeding {
  readonly desk: Desk;
  readonly root: string;
  readonly log: (line: string) => void;
}

const json = async <T>(desk: Desk, schema: z.ZodType<T>, method: string, path: string, body?: unknown): Promise<T> =>
  schema.parse(await controlOk(desk, method, path, body));

const closeProcess = async ({ desk }: Seeding, session: string): Promise<void> => {
  await controlOk(desk, "POST", `/api/sessions/${session}/close`, {});
  await poll(`session ${session} closing its process`, WAIT_MS, async () =>
    (await json(desk, SessionAlive, "GET", `/api/sessions/${session}`)).process_alive ? null : true,
  );
};

const dispatch = async (
  { desk, root }: Seeding,
  architect: string,
  goal: string,
  args: Readonly<Record<string, unknown>> & { readonly title: string },
  steps: readonly unknown[],
  states: readonly string[],
): Promise<z.output<typeof WorkflowDetail>> => {
  writeMockScenario(root, { envelope_steps: steps });
  await runSteps(desk, architect, [
    { mcp_call: { name: "workflow_dispatch", arguments: { ...args, goal_id: goal } } },
    { agent_message_chunk: `已派发子工作流：${args.title}` },
    { end: "end_turn" },
  ]);
  const child = (await json(desk, GoalDetail, "GET", `/api/goals/${goal}`)).workflows.find((item) => item.title === args.title);
  if (child === undefined) {
    throw new Error(`the dispatched workflow ${args.title} is not in goal ${goal}`);
  }
  if (child.verified === false) {
    await controlOk(desk, "POST", `/api/workflows/${child.id}/verify`, undefined);
  }
  return poll(`workflow ${args.title} reaching ${states.join(" or ")}`, WAIT_MS, async () => {
    const detail = await json(desk, WorkflowDetail, "GET", `/api/workflows/${child.id}`);
    return states.includes(detail.state) ? detail : null;
  });
};

const writeRepos = ({ root }: Seeding): void => {
  const reports = join(root, "report-src");
  mkdirSync(join(reports, "review"), { recursive: true });
  mkdirSync(join(reports, "present"), { recursive: true });
  writeFileSync(join(reports, "review", "index.html"), REVIEW_HTML);
  writeFileSync(join(reports, "present", "index.html"), PRESENTATION_HTML);
  const toolsRemote = join(root, "remotes", "tools");
  commitRepo(
    toolsRemote,
    {
      ".ail/plugin.yaml": pluginYaml(process.execPath),
      ".ail/scripts/step.mjs": 'process.stdout.write("step ok: " + process.argv.slice(2).join(" ") + "\\n");\n',
      ".ail/prompts/explorer.md": "你是探索节点，核实技术问题并交付结论。\n",
      ".ail/prompts/coder.md": "你是实现节点，按契约交付代码与验证。\n",
      ".ail/prompts/reviewer.md": "你是评审节点，逐项核查交付质量。\n",
    },
    "init tools plugin",
  );
  const sample = {
    "README.md": "# Sample App\n\n用于验证工作台各视图与对话工具调用的示例项目。\n",
    "src/shell.ts": "export const SHELL_WIDTHS = { left: 240, right: 360, minCenter: 400 } as const;\n",
    "src/tabs.ts": "export const FIXED_TABS = ['session', 'review', 'presentation', 'goal', 'bash'] as const;\n",
  };
  const projects = clientDirs(root, MAIN_CLIENT).projectsDir;
  commitRepo(join(projects, "app"), sample, "init sample app");
  commitRepo(join(clientDirs(root, CHAT_CLIENT).projectsDir, "site"), sample, "init sample site");
  commitRepo(join(projects, "main"), { ".ail/main.yaml": mainYaml(toolsRemote) }, "init main repo");
};

const seedEpic = async (seeding: Seeding): Promise<string> => {
  const { desk, root, log } = seeding;
  writeMockScenario(root, {
    envelope_steps: [
      { agent_message_chunk: "架构师已启动，准备拆解探索与执行子工作流。" + report({ state: "progress", wake_after_s: 1800, summary: "准备派发子工作流" }) },
      { end: "end_turn" },
    ],
  });
  const epic = await json(desk, GoalCreated, "POST", "/api/goals", {
    kind: "Epic",
    project: "app",
    title: EPIC_TITLE,
    request: "对比经典工作台与当前构建的外观交互，拆解探索与执行计划。",
  });
  const architect = epic.session_ids[0];
  if (architect === undefined) {
    throw new Error(`the epic started no architect session: ${JSON.stringify(epic)}`);
  }
  await waitForTurn(desk, architect, "ending the architect's first turn", (item) => item.ended_at !== null);
  const done = (summary: string, message: string): readonly unknown[] => [
    { agent_message_chunk: message + report({ state: "done", summary }) },
    { end: "end_turn" },
  ];
  const explore1 = await dispatch(
    seeding,
    architect,
    epic.goal_id,
    { project: "app", template: "tools/explore-task", title: "旧版外观基线调研", request: "输出两版界面结构差异演示报告。" },
    [
      { mcp_call: { name: "report_present", arguments: { title: PRESENTATION, path: join(root, "report-src", "present") } } },
      ...done("完成外观基线调研并推送演示报告", "已整理桌面与窄屏三栏结构差异，并推送演示报告。"),
    ],
    ["done"],
  );
  const explore2 = await dispatch(
    seeding,
    architect,
    epic.goal_id,
    { project: "app", template: "tools/explore-task", title: "按类页签与二级分栏原型", request: "验证 React 19 StrictMode 下嵌套 flexlayout 稳定性。" },
    done("嵌套 flexlayout 与浮层联动可行", "已在 React 19 StrictMode 下验证嵌套 flexlayout 与浮层协同正常。"),
    ["done"],
  );
  const shell = await dispatch(
    seeding,
    architect,
    epic.goal_id,
    {
      project: "app",
      template: "tools/exec-quick",
      title: "外壳三栏与顶栏尺寸还原",
      request: "还原 36px 双行顶栏、可拖拽边栏与折叠切换按钮。",
      basis: [explore1.id, explore2.id],
    },
    done("外壳三栏与顶栏尺寸已还原并通过检查", "已完成三栏外壳尺寸、拖拽边栏与双行顶栏对齐。"),
    ["done"],
  );
  await dispatch(
    seeding,
    architect,
    epic.goal_id,
    { project: "app", template: "tools/exec-chain", title: BLOCKED_WORKFLOW, request: "实现 5 个固定按类页签及页签最近记录下拉菜单。", depends_on: [shell.id] },
    [
      {
        agent_message_chunk:
          "窄屏下页签条触摸拖拽与外层三屏横滑存在冲突，需先确认手势仲裁规则。" +
          report({
            state: "blocked",
            summary: "等待确认窄屏下页签拖拽与三屏横滑的手势优先级",
            reason: "二级 flexlayout 在 390px 窄屏上的触摸拖拽会拦截边缘横滑，需要明确交互约定",
          }),
      },
      { end: "end_turn" },
    ],
    ["blocked"],
  );
  await dispatch(
    seeding,
    architect,
    epic.goal_id,
    { project: "app", template: "tools/exec-chain", title: REVIEW_WORKFLOW, request: "评估看板卡片批量读接口并推送 Review 确认。", basis: [explore1.id] },
    [
      { mcp_call: { name: "report_review", arguments: { title: WAITING_REVIEW, path: join(root, "report-src", "review") } } },
      { agent_message_chunk: "已推送方案评审报告，等待用户选择接口策略。" + report({ state: "waiting", summary: `等待用户确认${WAITING_REVIEW}` }) },
      { end: "end_turn" },
    ],
    ["waiting"],
  );
  const talking = await dispatch(
    seeding,
    architect,
    epic.goal_id,
    { project: "app", template: "tools/exec-chain", title: "会话输入卡与提纲导轨对齐", request: "对齐会话页的底部输入卡与左侧提纲导轨。", basis: [explore2.id] },
    [
      {
        agent_message_chunk:
          "已完成输入卡布局初版，正在校准提纲导轨断点。" + report({ state: "progress", wake_after_s: 1800, summary: "正在校准输入卡与提纲导轨" }),
      },
      { end: "end_turn" },
    ],
    ["running", "waiting"],
  );
  const talkingSession = talking.sessions[0]?.id;
  if (talkingSession === undefined) {
    throw new Error(`workflow ${talking.id} has no session`);
  }
  await waitForTurn(desk, talkingSession, "ending its first turn", (item) => item.ended_at !== null);
  await controlOk(desk, "POST", `/api/sessions/${talkingSession}/takeover`, {});
  await runSteps(desk, architect, [
    { mcp_call: { name: "report_review", arguments: { title: QUESTION_CARD.title, question: QUESTION_CARD } } },
    { agent_message_chunk: "已向用户推送方案确认问题卡，等待答复后推进剩余执行模块。" },
    { end: "end_turn" },
  ]);
  await controlOk(desk, "POST", `/api/sessions/${architect}/handback`, {});
  log(`seed: epic ${epic.goal_id} with six workflows, a waiting question card and a talking workflow`);
  return epic.goal_id;
};

const seedPlaybooks = async ({ desk, log }: Seeding): Promise<void> => {
  for (const [index, title] of DONE_PLAYBOOKS.entries()) {
    const created = await json(desk, GoalCreated, "POST", "/api/goals", {
      kind: "Playbook",
      project: "main",
      title,
      template: "tools/two-step",
      inputs: { profile: index === 0 ? "fast" : "full" },
    });
    await poll(`playbook ${title} completing`, WAIT_MS, async () =>
      (await json(desk, GoalDetail, "GET", `/api/goals/${created.goal_id}`)).state === "completed" ? true : null,
    );
  }
  log(`seed: ${DONE_PLAYBOOKS.length} completed playbooks`);
};

const routerEvent = (desk: Desk, what: string, match: (event: z.output<typeof Event>) => boolean): Promise<z.output<typeof Event>> =>
  poll(what, WAIT_MS, async () => (await json(desk, Items(Event), "GET", "/api/events?target=router&limit=50")).items.find(match) ?? null);

const seedRouter = async ({ desk, root, log }: Seeding): Promise<void> => {
  writeMockScenario(root, {
    envelope_steps: [{ agent_message_chunk: "已收到请求，已检索看板并确认当前活跃 Epic 进度正常。" }, { end: "end_turn" }],
  });
  await controlOk(desk, "POST", "/api/router/messages", { text: "请汇总当前经典工作台还原 Epic 的阻塞项与待答报告。" });
  await routerEvent(desk, "a router event delivered", (event) => event.state === "delivered");
  const router = (await json(desk, Items(z.looseObject({ id: z.string() })), "GET", "/api/sessions?owner=server&limit=5")).items[0];
  if (router === undefined) {
    throw new Error("no router session after a delivered router event");
  }
  await waitForTurn(desk, router.id, "ending its reply", (item) => item.ended_at !== null);
  await controlOk(desk, "POST", `/api/sessions/${router.id}/takeover`, {});
  await controlOk(desk, "POST", "/api/router/messages", { text: "临时巡检：已合并至现有任务，可丢弃。" });
  const dropped = await routerEvent(desk, "the router event to drop pending", (event) => event.state === "pending" && event.summary.includes("临时巡检"));
  await controlOk(desk, "POST", `/api/events/${dropped.id}/drop`, { reason: "已合并到经典工作台还原 Epic" });
  await controlOk(desk, "POST", "/api/router/messages", { text: "待处理：评审通过后触发第一批外壳还原工作流。" });
  await routerEvent(desk, "a router event pending", (event) => event.state === "pending" && event.summary.includes("待处理"));
  log(`seed: router ${router.id} with delivered, dropped and pending events`);
};

const seedDirect = async (seeding: Seeding): Promise<string> => {
  const { desk, root, log } = seeding;
  writeMockScenario(root, {
    prompt_steps: false,
    turn: [
      { agent_thought_chunk: "先用 glob 和 view 读取示例项目的布局常量与固定页签定义。" },
      { mcp_call: { name: "glob", arguments: { pattern: "src/**/*.ts" } } },
      { mcp_call: { name: "view", arguments: { path: "src/shell.ts" } } },
      { context_usage: { used: 38400, size: 200000 } },
      {
        agent_message_chunk: [
          "已检查 `site` 仓库结构并读取 `src/shell.ts`：",
          "",
          "```ts",
          "export const SHELL_WIDTHS = { left: 240, right: 360, minCenter: 400 } as const;",
          "```",
          "",
          "| 区域 | 经典默认宽度 | 当前宽度 |",
          "| --- | --- | --- |",
          "| 左栏 | 可拖拽（最小 200px） | 固定 18rem（288px） |",
          "| 右栏 | 可拖拽（最小 320px） | 固定 22rem（352px） |",
          "| 中栏 | 自适应（最小 400px） | 自适应 `minmax(0, 1fr)` |",
        ].join("\n"),
      },
      { end: "end_turn", usage: { inputTokens: 12400, outputTokens: 640 } },
    ],
    next_prompt: [
      { mcp_call: { name: "report_review", arguments: { title: ANSWERED_CARD.title, question: ANSWERED_CARD } } },
      { context_usage: { used: 44800, size: 200000 } },
      { agent_message_chunk: "已推送色板复用确认卡，等待你的确认答复。" },
      { end: "end_turn", usage: { inputTokens: 14200, outputTokens: 280 } },
    ],
    third_prompt: [
      { context_usage: { used: 47200, size: 200000 } },
      { agent_message_chunk: "收到确认，后续样式将继续沿用 `--desk-*` 暖纸色板，不另建变量表。" },
      { end: "end_turn", usage: { inputTokens: 15100, outputTokens: 210 } },
    ],
    turns: [{ cost_usd: 0.042 }, { cost_usd: 0.018 }, { cost_usd: 0.014 }],
  });
  const { session_id: direct } = await json(desk, SessionCreated, "POST", "/api/sessions", {
    client: CHAT_CLIENT,
    harness: "claude",
    project: "site",
    permissions: USER_PERMISSIONS,
  });
  await runMessage(desk, direct, "请先读取 site 仓库里的布局常量，并列出两版默认栏宽对照表。");
  await runMessage(desk, direct, "推送一张色板复用确认卡让我归档记录。");
  const answered = await poll("the direct session's review report", WAIT_MS, async () =>
    (await json(desk, Items(Report), "GET", `/api/reports?session_id=${direct}&kind=review`)).items[0] ?? null,
  );
  await controlOk(desk, "POST", `/api/reports/${answered.id}/answer`, { version: answered.latest.version, answer: "复用现有 --desk-* 色板" });
  await waitForTurn(desk, direct, "ending the report reply", (item) => item.trigger === "report_reply" && item.ended_at !== null);

  await closeProcess(seeding, direct);
  writeMockScenario(root, {
    prompt_steps: false,
    turn: [
      { mcp_call: { name: "run", arguments: { command: LOG_SCRIPT, wait_s: 0 } } },
      { context_usage: { used: 56000, size: 200000 } },
      { agent_message_chunk: "已启动后台校验作业并生成 120 行输出日志，作业结束后可在作业日志里查看完整输出。" },
      { end: "end_turn", usage: { inputTokens: 16200, outputTokens: 320 } },
    ],
    next_prompt: turn(
      "整理顶栏高度、字号与三区双行结构差异。",
      64400,
      "### 顶栏高度与字号\n\n经典版 `--bar-height: 36px`、`font: 13px/1.5`，三区首行统一使用 `--desk-sunken`、次行使用 `--desk-paper`。\n\n- 关键核查项：顶栏对齐、折叠按钮位置、边框线贯通感。",
      17400,
      410,
    ),
    third_prompt: turn(
      "整理左栏五色计数与五个快览列表结构。",
      72800,
      "### 左栏五色计数与快览结构\n\n经典版左栏在单行标题右侧展示五色紧凑数字与连接圆点，下方 5 个列表按轻底线分隔。\n\n- 关键核查项：首屏垂直信息密度与扫描效率。",
      18500,
      420,
    ),
    turns: [{ cost_usd: 0.025 }, { cost_usd: 0.031 }, { cost_usd: 0.033 }],
  });
  await runMessage(desk, direct, "跑一次 120 行日志的后台校验作业，用来验证作业日志视图。");
  await poll("the 120-line job ending", WAIT_MS, async () =>
    (await json(desk, Items(Job), "GET", `/api/jobs?session_id=${direct}`)).items.some((job) => job.state === "exited") ? true : null,
  );
  await runMessage(desk, direct, "核对一下两版顶栏高度、字号与双行结构有什么差别。");
  await runMessage(desk, direct, "再核对左栏五色计数与快览分组的视觉密度。");

  await closeProcess(seeding, direct);
  writeMockScenario(root, {
    prompt_steps: false,
    turn: turn(
      "整理中栏按类固定页签与二级会话条结构。",
      81200,
      "### 中栏按类页签与二级会话条\n\n经典版中栏固定 5 个不可关闭页签（会话、R、P、Goal、Bash），会话内再嵌套二级 flexlayout 支持钉选和分栏。\n\n- 关键核查项：固定槽位肌肉记忆与 `+` 新建入口。",
      19600,
      440,
    ),
    next_prompt: turn(
      "整理会话页提纲导轨与底部输入卡。",
      89600,
      "### 会话页提纲导轨与底部输入卡\n\n经典版会话页左侧在宽度 ≥640px 时展示 Prompt 提纲导轨，底部用悬浮圆角输入卡集中显示 Harness 图标与模型、思考档位选择器。",
      20800,
      460,
    ),
    third_prompt: turn(
      "整理右栏页签与窄屏 390×844 切换体验。",
      98000,
      "### 右栏切换方式与窄屏体验\n\n1. 经典版右栏是 5 个横排单选页签（看板、Router、召回、Script、Bash），整列高度留给当前视图。\n2. 经典版窄屏用中栏顶行两端的图标与横滑打开左右覆层，没有底栏。",
      22100,
      480,
    ),
    turns: [{ cost_usd: 0.036 }, { cost_usd: 0.039 }, { cost_usd: 0.044 }],
  });
  await runMessage(desk, direct, "总结中栏按类固定页签和按对象多页签的核心交互差异。");
  await runMessage(desk, direct, "对比会话页里的提纲导轨和底部输入卡。");
  await runMessage(desk, direct, "最后汇总右栏切换方式和 390×844 窄屏体验的差异。");
  await closeProcess(seeding, direct);
  log(`seed: direct session ${direct} with tool calls, an answered review card and a finished job`);
  return direct;
};

const seedSecond = async ({ desk, root, log }: Seeding): Promise<void> => {
  writeMockScenario(root, {
    prompt_steps: false,
    turn: [{ agent_message_chunk: "主工作站在线，工作区干净，可以接着派发构建。" }, { end: "end_turn" }],
  });
  const { session_id: second } = await json(desk, SessionCreated, "POST", "/api/sessions", {
    client: MAIN_CLIENT,
    harness: "claude",
    permissions: ["workspace_read"],
  });
  await runMessage(desk, second, "检查主工作站的连接与工作区状态。");
  log(`seed: session ${second} on ${MAIN_CLIENT}`);
};

const checkReports = async ({ desk }: Seeding): Promise<void> => {
  const reports = (await json(desk, Items(Report), "GET", "/api/reports?limit=50")).items;
  const kinds = reports.map((item) => item.kind).sort();
  if (JSON.stringify(kinds) !== JSON.stringify(["presentation", "review", "review", "review"])) {
    throw new Error(`the seed should hold one presentation and three review reports, got ${JSON.stringify(reports)}`);
  }
};

export interface Seeded {
  readonly session: string;
}

export interface SeedOptions {
  readonly binary: string;
  readonly agent: string;
  readonly root: string;
  readonly logs: string;
  readonly name: string;
  readonly log: (line: string) => void;
}

export const seedData = async (options: SeedOptions): Promise<Seeded> => {
  const { binary, agent, root, logs, name, log } = options;
  mkdirSync(logs, { recursive: true });
  const group = processGroup(binary, logs, log);
  let failed = true;
  try {
    const desk = await startDesk(group, join(root, "desk"), name);
    const env = mockHarnessEnv(root, agent);
    for (const client of CLIENTS) {
      const dirs = clientDirs(root, client);
      mkdirSync(dirs.projectsDir, { recursive: true });
      await joinClient(group, desk, dirs, name);
      await startDaemon(group, desk, dirs, name, env);
    }
    const seeding: Seeding = { desk, root, log };
    writeRepos(seeding);
    await controlOk(desk, "PUT", "/api/cfg/harness-bindings", { items: [{ scope: "tier", key: "default", harness: "claude" }] });
    await controlOk(desk, "PUT", "/api/main-repo", { client: MAIN_CLIENT, name: "main" });
    await poll("the catalog listing tools/explore-task", WAIT_MS, async () =>
      (await desk.control("GET", "/api/catalog", undefined)).text.includes("tools/explore-task") ? true : null,
    );
    const epic = await seedEpic(seeding);
    await seedPlaybooks(seeding);
    await seedRouter(seeding);
    const session = await seedDirect(seeding);
    await seedSecond(seeding);
    await controlOk(desk, "POST", "/api/journal", {
      goal_id: epic,
      project: "app",
      summary: "完成两版外观对照的同造数数据集",
      detail: { milestone: "look-seed", clients: CLIENTS },
    });
    await checkReports(seeding);
    failed = false;
    return { session };
  } finally {
    await group.stop(failed);
  }
};
