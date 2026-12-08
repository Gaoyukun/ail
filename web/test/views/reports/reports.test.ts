import { describe, expect, it } from "vitest";
import { NO_BADGE, reportBadges, sessionBadge } from "../../../src/ui/report-badges.ts";
import {
  NO_REPORT_FILTER,
  entryList,
  entryName,
  feedbackBody,
  feedbackDraft,
  fill,
  recallSections,
  repliesOf,
  reportListQuery,
  reportPageUrl,
  shareBody,
  shownReports,
  versionQuery,
  versionsQuery,
} from "../../../src/views/reports/derive.ts";
import { reportOf, versionOf } from "../fixtures.ts";

const at = (time: number, state: "waiting" | "answered" | null = null) => ({ version: 1, title: "t", session: "s_1-1", role: "tools/coder", state, at: time });

describe("f_9_report_badges", () => {
  it("f_9_report_badges_count_by_host_with_the_workflow_first", () => {
    const badges = reportBadges([
      reportOf("r_1", { kind: "review", waiting: true, workflow_id: "w_1-1", session_id: "s_1-1" }),
      reportOf("r_2", { kind: "presentation", workflow_id: "w_1-1", session_id: "s_1-2" }),
      reportOf("r_3", { kind: "review", session_id: "s_2-1" }),
      reportOf("r_4", { kind: "presentation", session_id: null }),
    ]);
    expect(badges.get("workflow:w_1-1")).toEqual({ review: 1, presentation: 1, waiting: 1 });
    expect(badges.get("session:s_2-1")).toEqual({ review: 1, presentation: 0, waiting: 0 });
    expect(badges.size).toBe(2);
    expect(sessionBadge(badges, { id: "s_1-2", workflow_id: "w_1-1" })).toEqual({ review: 1, presentation: 1, waiting: 1 });
    expect(sessionBadge(badges, { id: "s_2-1", workflow_id: null })).toEqual({ review: 1, presentation: 0, waiting: 0 });
    expect(sessionBadge(badges, { id: "s_3-1", workflow_id: null })).toBe(NO_BADGE);
  });
});

describe("f_9_report_filters", () => {
  it("f_9_report_list_query_sends_only_set_filters", () => {
    expect(reportListQuery(NO_REPORT_FILTER)).toEqual({ limit: 50 });
    expect(reportListQuery({ workflow_id: " w_1-1 ", session_id: "", kind: "review", waiting: true })).toEqual({
      limit: 50,
      workflow_id: "w_1-1",
      kind: "review",
      waiting: true,
    });
    expect(reportListQuery({ ...NO_REPORT_FILTER, session_id: "s_1-1", kind: "other" })).toEqual({ limit: 50, session_id: "s_1-1" });
  });
});

describe("f_9_report_entries", () => {
  it("f_9_report_entry_names_carry_the_kind", () => {
    expect(entryName({ name: "Right panel data", kind: "review" })).toBe("Right panel data-R");
    expect(entryName({ name: "s_13-1", kind: "presentation" })).toBe("s_13-1-P");
  });

  it("f_9_report_entry_menu_lists_one_kind_by_goal_waiting_first_and_counts_the_waiting", () => {
    const reports = [
      reportOf("r_old", { goal_id: "g_1", latest: at(100) }),
      reportOf("r_new", { goal_id: "g_2", latest: at(300) }),
      reportOf("r_wait", { goal_id: "g_1", waiting: true, latest: at(200, "waiting") }),
      reportOf("r_p", { kind: "presentation", goal_id: "g_2", latest: at(400) }),
      reportOf("r_wait2", { goal_id: null, waiting: true, latest: at(50, "waiting") }),
    ];
    const reviews = entryList(reports, "review");
    expect(reviews.entries.map((report) => report.id)).toEqual(["r_wait", "r_old", "r_wait2", "r_new"]);
    expect(reviews.waiting).toBe(2);
    const presentations = entryList(reports, "presentation");
    expect(presentations.entries.map((report) => report.id)).toEqual(["r_p"]);
    expect(presentations.waiting).toBe(0);
  });

  it("f_9_recall_sections_put_waiting_reviews_first_and_archive_the_rest_by_kind_newest_first_by_goal", () => {
    const reports = [
      reportOf("r_a", { goal_id: "g_1", latest: at(100) }),
      reportOf("r_b", { goal_id: "g_2", waiting: true, latest: at(300, "waiting") }),
      reportOf("r_c", { kind: "presentation", goal_id: "g_1", latest: at(250) }),
      reportOf("r_d", { goal_id: "g_2", latest: at(400, "answered") }),
      reportOf("r_e", { goal_id: "g_1", latest: at(350) }),
      reportOf("r_f", { kind: "presentation", goal_id: "g_2", latest: at(260) }),
    ];
    const sections = recallSections(reports);
    expect(sections.waiting.map((report) => report.id)).toEqual(["r_b"]);
    expect(sections.presentations.map((report) => report.id)).toEqual(["r_f", "r_c"]);
    expect(sections.reviews.map((report) => report.id)).toEqual(["r_d", "r_e", "r_a"]);
  });

  it("f_9_recall_marks_the_reports_the_r_and_p_classes_show", () => {
    expect(
      shownReports([{ view: "report", report_id: "r_1", version: 2 }, null, undefined, { view: "goal", goal_id: "g_1" }, { view: "report", report_id: "r_2" }]),
    ).toEqual(["r_1", "r_2"]);
  });
});

describe("f_9_report_replies", () => {
  it("f_9_report_replies_list_a_reviews_answer_or_skip_and_a_presentations_feedback", () => {
    expect(repliesOf("review", versionOf(1, { state: "waiting" }))).toEqual([]);
    expect(repliesOf("review", versionOf(1, { state: "answered", answer: "CSV", resolved_at: 5_000 }))).toEqual([
      { key: "answer", kind: "answer", text: "CSV", at: 5_000 },
    ]);
    expect(repliesOf("review", versionOf(1, { state: "skipped", answer: null, resolved_at: 6_000 }))).toEqual([
      { key: "skip", kind: "skip", text: null, at: 6_000 },
    ]);
    expect(repliesOf("review", versionOf(1, { state: "answered", answer: { store: "sqlite" }, resolved_at: 7_000 }))[0]?.text).toBe(
      JSON.stringify({ store: "sqlite" }, null, 2),
    );
    expect(
      repliesOf(
        "presentation",
        versionOf(2, {
          state: null,
          feedback: [
            { text: "tighten slide 2", at: 8_000 },
            { text: "ok now", at: 9_000 },
          ],
        }),
      ),
    ).toEqual([
      { key: "feedback:0", kind: "feedback", text: "tighten slide 2", at: 8_000 },
      { key: "feedback:1", kind: "feedback", text: "ok now", at: 9_000 },
    ]);
    expect(feedbackDraft("r_1", 2)).toBe("report:r_1:2");
    expect(feedbackBody(2, "ok")).toEqual({ version: 2, text: "ok" });
  });

  it("f_9_report_words_fill_their_placeholders_and_fail_on_a_missing_one", () => {
    expect(fill("第 {n} 版", { n: 3 })).toBe("第 3 版");
    expect(fill("{n} 个入口 · {m} 个显示中", { n: 4, m: 1 })).toBe("4 个入口 · 1 个显示中");
    expect(() => fill("{name}（{n}）", { n: 1 })).toThrow("{name}");
  });
});

describe("f_9_report_tab_derive", () => {
  it("f_9_report_page_url_carries_lang_and_style_only_when_themed", () => {
    expect(reportPageUrl("/api/reports/r_1/versions/2/files/index.html", "zh", null)).toBe(
      "/api/reports/r_1/versions/2/files/index.html?lang=zh",
    );
    expect(reportPageUrl("/p/index.html", "en", "/plugins/skin/0123456789ab/theme.css")).toBe(
      "/p/index.html?lang=en&style=%2Fplugins%2Fskin%2F0123456789ab%2Ftheme.css",
    );
    expect(reportPageUrl("/p/index.html?x=1", "zh", null)).toBe("/p/index.html?x=1&lang=zh");
  });

  it("f_9_report_version_reads_and_share_body", () => {
    expect(versionQuery(3)).toEqual({ after_seq: 2, limit: 1 });
    expect(versionsQuery(null)).toEqual({ tail: true, limit: 20 });
    expect(versionsQuery(5)).toEqual({ before_seq: 5, limit: 20 });
    expect(shareBody(true)).toEqual({ shared: true });
    expect(shareBody(false)).toEqual({ shared: false });
  });
});
