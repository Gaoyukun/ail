export const MAIN_CLIENT = "workstation";

export const CHAT_CLIENT = "build-worker";

export const CLIENTS: readonly string[] = Object.freeze([MAIN_CLIENT, CHAT_CLIENT]);

export const EPIC_TITLE = "经典工作台外观还原与验证";

export const DONE_PLAYBOOKS: readonly string[] = Object.freeze(["发布前静态检查流水线", "旧版契约快照核验"]);

export const BLOCKED_WORKFLOW = "中栏按类页签与菜单实现";

export const REVIEW_WORKFLOW = "右栏接口与看板数据聚合";
export const WAITING_REVIEW = "右栏接口与看板数据聚合方案";

export const ANSWERED_REVIEW = "确认字体与色板 Token 复用";

export const QUESTION_REVIEW = "确认经典外观还原范围与新功能落位";

export const PRESENTATION = "经典工作台外观基线调研";

export const LIVE_JOB_MESSAGE = "启动一个持续输出的巡检作业，跑着的时候我看看后台药丸。";

export const LIVE_JOB_REPLY = "巡检作业已在后台启动，每 3 秒输出一行。";
