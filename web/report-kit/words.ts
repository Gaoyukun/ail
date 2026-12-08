export type Language = "zh" | "en";

const at = (lang: Language, time: string | null): string => {
  if (time === null) {
    return "";
  }
  return lang === "zh" ? `（${time}）` : ` (${time})`;
};

export const REVIEW_WORDS = Object.freeze({
  zh: Object.freeze({
    comment: "总体意见（可选；跳过时作为说明）",
    skip: "跳过评审",
    skipTitle: "不作答，直接通知会话继续；总体意见作为说明一并送去",
    submit: "提交评审",
    recommended: "推荐",
    note: "补充（可选）",
    answer: "你的回答",
    sending: "提交中…",
    failed: (message: string) => `没提交上：${message}`,
    answerFirst: "先回答问题或写下总体意见",
    answered: (time: string | null) => `这一版已作答${at("zh", time)}，不能再提交。`,
    skipped: (time: string | null) => `这一版已跳过${at("zh", time)}，已通知会话继续。`,
    withdrawn: (reason: string | null) => (reason === null ? "这一版已撤回，不能再作答。" : `这一版已撤回，不能再作答：${reason}`),
  }),
  en: Object.freeze({
    comment: "Overall comments (optional; sent as the note when skipping)",
    skip: "Skip review",
    skipTitle: "Go on without answering: the session is told right away, with the overall comments as a note",
    submit: "Submit review",
    recommended: "Recommended",
    note: "Notes (optional)",
    answer: "Your answer",
    sending: "Submitting…",
    failed: (message: string) => `Not submitted: ${message}`,
    answerFirst: "Answer a question or write overall comments first",
    answered: (time: string | null) => `This version was answered${at("en", time)}; it takes no more answers.`,
    skipped: (time: string | null) => `This version was skipped${at("en", time)}; the session was told to go on.`,
    withdrawn: (reason: string | null) =>
      reason === null ? "This version was withdrawn and takes no answers." : `This version was withdrawn and takes no answers: ${reason}`,
  }),
});

export const PRESENT_WORDS = Object.freeze({
  zh: Object.freeze({
    feedback: "你的意见和建议",
    submit: "提交意见",
    writeFirst: "先写下你的意见",
    sending: "提交中…",
    sent: (time: string) => `已发给会话（${time}），可以接着补充`,
    failed: (message: string) => `没提交上：${message}`,
    noNotes: "这一页没有讲稿。",
  }),
  en: Object.freeze({
    feedback: "Your comments and suggestions",
    submit: "Submit feedback",
    writeFirst: "Write your comments first",
    sending: "Submitting…",
    sent: (time: string) => `Sent to the session (${time}); you can add more`,
    failed: (message: string) => `Not submitted: ${message}`,
    noNotes: "This slide has no speaker notes.",
  }),
});

export const SKIN_WORDS = Object.freeze({
  zh: Object.freeze({ refused: (reason: string) => `皮肤样式没有加载，用缺省皮肤：${reason}` }),
  en: Object.freeze({ refused: (reason: string) => `The skin stylesheet was not loaded; the default skin is used: ${reason}` }),
});

export const FOR_AGENT = Object.freeze({
  yes: "是",
  no: "否",
  listSep: "、",
  line: (name: string, value: string) => `${name}：${value}`,
  picked: "选择",
  none: "未选",
  unfilled: "未填",
  answer: "回答",
  note: "补充",
  unanswered: "未答",
  overall: "总体意见",
});
