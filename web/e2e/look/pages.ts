import type { Driver, Target } from "./drive.ts";
import {
  ANSWERED_REVIEW,
  BLOCKED_WORKFLOW,
  CHAT_CLIENT,
  EPIC_TITLE,
  LIVE_JOB_REPLY,
  MAIN_CLIENT,
  PRESENTATION,
  REVIEW_WORKFLOW,
  WAITING_REVIEW,
} from "./fixture.ts";

export type ViewportName = "desktop" | "narrow";

export interface LookPage {
  readonly id: string;
  readonly title: string;
  readonly viewports: readonly ViewportName[];
  readonly run: (driver: Driver) => Promise<void>;
}

const BOTH: readonly ViewportName[] = Object.freeze(["desktop", "narrow"]);
const NARROW_ONLY: readonly ViewportName[] = Object.freeze(["narrow"]);

const RIGHT: Target = { role: "complementary", name: "视图" } as const;
const CENTER: Target = { flex: "tab" } as const;
const CHAT_ROW: Target = { role: "row", name: CHAT_CLIENT, exact: false } as const;

const home = async (driver: Driver): Promise<void> => {
  await driver.open("");
  await driver.ready();
};

const openChat = async (driver: Driver): Promise<void> => {
  await home(driver);
  await driver.centerTab("会话");
  await driver.click(CHAT_ROW);
  await driver.see({ text: LIVE_JOB_REPLY, exact: false });
};

const openReport = async (driver: Driver, title: string, tab: string, group?: string): Promise<void> => {
  await home(driver);
  await driver.screen("right");
  await driver.rightTab("召回");
  if (group !== undefined) {
    await driver.click({ role: "button", name: group, exact: false, within: RIGHT });
  }
  await driver.click({ role: "button", name: title, exact: false, within: RIGHT });
  await driver.leave("right");
  await driver.centerTab(tab);
  await driver.see({ text: title });
};

const goalList = async (driver: Driver): Promise<void> => {
  await home(driver);
  await driver.centerTab("Goal");
  await driver.see({ text: EPIC_TITLE, exact: false });
};

const defineRightPanel = (id: string, title: string, label: string): LookPage => ({
  id,
  title,
  viewports: BOTH,
  run: async (driver) => {
    await home(driver);
    await driver.screen("right");
    await driver.rightTab(label);
    await driver.settle();
  },
});

export const PAGES: readonly LookPage[] = Object.freeze([
  {
    id: "01-home",
    title: "默认首页（三栏全貌）",
    viewports: BOTH,
    run: async (driver) => {
      await home(driver);
      await driver.settle();
    },
  },
  {
    id: "02-left-region",
    title: "左栏（连接态、计数、各快览列表）",
    viewports: BOTH,
    run: async (driver) => {
      await home(driver);
      await driver.screen("left");
      await driver.see({ role: "navigation", name: "待处理" });
      await driver.settle();
    },
  },
  {
    id: "03-center-empty",
    title: "中栏 R 类空态",
    viewports: BOTH,
    run: async (driver) => {
      await home(driver);
      await driver.centerTab("R");
      await driver.settle();
    },
  },
  {
    id: "04-session-chat",
    title: "会话页（长对话、工具调用、输入卡）",
    viewports: BOTH,
    run: async (driver) => {
      await openChat(driver);
      await driver.settle();
    },
  },
  {
    id: "05-session-new",
    title: "新建会话页",
    viewports: BOTH,
    run: async (driver) => {
      await home(driver);
      await driver.centerTab("会话");
      await driver.see(CHAT_ROW);
      await driver.settle();
    },
  },
  {
    id: "06-review-waiting",
    title: "R：待答的 HTML 评审报告",
    viewports: BOTH,
    run: async (driver) => {
      await openReport(driver, WAITING_REVIEW, "R");
      await driver.settle();
    },
  },
  {
    id: "07-review-answered",
    title: "R：已答的问题卡",
    viewports: BOTH,
    run: async (driver) => {
      await openReport(driver, ANSWERED_REVIEW, "R", "评审报告");
      await driver.settle();
    },
  },
  {
    id: "08-presentation",
    title: "P：展示报告",
    viewports: BOTH,
    run: async (driver) => {
      await openReport(driver, PRESENTATION, "P");
      await driver.settle();
    },
  },
  {
    id: "09-goal-list",
    title: "中栏 Goal 类的 Goal 列表",
    viewports: BOTH,
    run: async (driver) => {
      await goalList(driver);
      await driver.settle();
    },
  },
  {
    id: "10-goal-detail",
    title: "Goal 详情",
    viewports: BOTH,
    run: async (driver) => {
      await goalList(driver);
      await driver.click({ role: "button", name: EPIC_TITLE, within: CENTER });
      await driver.see({ text: BLOCKED_WORKFLOW, exact: false, within: CENTER });
      await driver.settle();
    },
  },
  {
    id: "11-goal-detail-workflow",
    title: "Goal 详情里展开受阻的 Workflow",
    viewports: BOTH,
    run: async (driver) => {
      await goalList(driver);
      await driver.click({ role: "button", name: EPIC_TITLE, within: CENTER });
      await driver.click({ role: "button", name: BLOCKED_WORKFLOW, within: CENTER });
      await driver.settle();
    },
  },
  {
    id: "12-terminal",
    title: "Bash 类（实时终端）",
    viewports: BOTH,
    run: async (driver) => {
      await home(driver);
      await driver.screen("right");
      await driver.rightTab("Bash");
      await driver.settle();
      await driver.click({ role: "button", name: "pty_", exact: false, within: { role: "region", name: `${MAIN_CLIENT} 上开着的终端` } });
      await driver.see({ role: "textbox", name: "Terminal input" });
      await driver.leave("right");
      await driver.centerTab("Bash");
      await driver.see({ role: "textbox", name: "Terminal input" });
      await driver.settle();
    },
  },
  {
    id: "13-config",
    title: "配置整页",
    viewports: BOTH,
    run: async (driver) => {
      await driver.open("#view=config");
      await driver.see({ role: "navigation", name: "设置的各部分" });
      await driver.settle();
    },
  },
  {
    id: "14-telemetry",
    title: "观测整页（#view=telemetry）",
    viewports: BOTH,
    run: async (driver) => {
      await driver.open("#view=telemetry");
      await driver.settle();
    },
  },
  {
    id: "15-journal",
    title: "Journal",
    viewports: BOTH,
    run: async (driver) => {
      await goalList(driver);
      await driver.click({ role: "button", name: "Journal" });
      await driver.see({ text: "完成两版外观对照的同造数数据集" });
      await driver.settle();
    },
  },
  {
    id: "16-job-pill",
    title: "会话页后台药丸点开的明细浮层",
    viewports: BOTH,
    run: async (driver) => {
      await openChat(driver);
      await driver.click({ role: "button", name: "后台任务", exact: false });
      await driver.see({ role: "region", name: "后台任务", exact: false });
      await driver.settle();
    },
  },
  defineRightPanel("17-right-board", "右栏：看板", "看板"),
  defineRightPanel("18-right-router", "右栏：Router", "Router"),
  defineRightPanel("19-right-recall", "右栏：召回", "召回"),
  defineRightPanel("20-right-script", "右栏：Script", "Script"),
  defineRightPanel("21-right-bash", "右栏：Bash（终端列表）", "Bash"),
  {
    id: "22-session-table",
    title: "新建会话页下方的全部会话表",
    viewports: BOTH,
    run: async (driver) => {
      await home(driver);
      await driver.centerTab("会话");
      await driver.reveal(CHAT_ROW);
      await driver.settle();
    },
  },
  {
    id: "23-config-machines",
    title: "配置整页的「机器」分区",
    viewports: BOTH,
    run: async (driver) => {
      await driver.open("#view=config");
      await driver.see({ text: CHAT_CLIENT, within: { role: "region", name: "机器" } });
      await driver.settle();
      await driver.reveal({ role: "region", name: "机器" });
      await driver.settle();
    },
  },
  {
    id: "24-overlay-recent",
    title: "R 类第 2 行的入口菜单",
    viewports: BOTH,
    run: async (driver) => {
      await openReport(driver, WAITING_REVIEW, "R");
      await driver.click({ role: "button", name: `${REVIEW_WORKFLOW}-R`, exact: false, within: CENTER });
      await driver.settle();
    },
  },
  {
    id: "25-overlay-model",
    title: "输入卡的模型选择浮层",
    viewports: BOTH,
    run: async (driver) => {
      await openChat(driver);
      await driver.click({ role: "button", name: "模型", exact: false });
      await driver.see({ role: "listbox", name: "model" });
      await driver.settle();
    },
  },
  {
    id: "26-overlay-terminate",
    title: "看板卡片「终止」的锚定浮层",
    viewports: BOTH,
    run: async (driver) => {
      await home(driver);
      await driver.screen("right");
      await driver.rightTab("看板");
      const card: Target = { role: "button", name: BLOCKED_WORKFLOW, within: RIGHT };
      await driver.click(card);
      await driver.click({ role: "button", name: "终止", within: RIGHT, near: card });
      await driver.see({ role: "textbox", name: "终止的原因（必填）" });
      await driver.settle();
    },
  },
  {
    id: "27-narrow-left",
    title: "窄屏：左覆层",
    viewports: NARROW_ONLY,
    run: async (driver) => {
      await home(driver);
      await driver.screen("left");
      await driver.settle();
    },
  },
  {
    id: "28-narrow-center",
    title: "窄屏：中栏（会话）",
    viewports: NARROW_ONLY,
    run: async (driver) => {
      await openChat(driver);
      await driver.settle();
    },
  },
  {
    id: "29-narrow-right",
    title: "窄屏：右覆层",
    viewports: NARROW_ONLY,
    run: async (driver) => {
      await home(driver);
      await driver.screen("right");
      await driver.settle();
    },
  },
]);
