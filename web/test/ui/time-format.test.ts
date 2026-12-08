import { describe, expect, it } from "vitest";
import { formatClock, formatDate, formatElapsed, formatRecent, formatShort } from "../../src/ui/RelativeTime.tsx";
import { errorText } from "../../src/ui/workflow.ts";

const UTC = Object.freeze({ zone: "UTC", date_format: "yy-MM-dd_HH:mm" });

const SHANGHAI = Object.freeze({ zone: "Asia/Shanghai", date_format: "yyyy/MM/dd HH:mm" });

const AT = 1_796_659_500_000;

describe("f_9_time_format", () => {
  it("f_9_short_date_is_month_day_hour_minute_in_the_configured_zone", () => {
    expect(AT).toBe(Date.UTC(2026, 11, 7, 16, 5));
    expect(formatShort(AT, UTC)).toBe("12/07 16:05");
    expect(formatShort(AT, SHANGHAI)).toBe("12/08 00:05");
    expect(formatClock(AT, UTC)).toBe("16:05");
    expect(formatClock(AT, SHANGHAI)).toBe("00:05");
  });

  it("f_9_date_format_follows_the_preference_tokens", () => {
    expect(formatDate(AT, UTC)).toBe("26-12-07_16:05");
    expect(formatDate(AT, SHANGHAI)).toBe("2026/12/08 00:05");
  });

  it("f_9_recent_times_drop_the_date_on_the_same_day_in_the_zone", () => {
    const now = Date.UTC(2026, 11, 7, 15, 0);
    expect(formatRecent(AT, now, UTC)).toBe("16:05");
    expect(formatRecent(AT, now, SHANGHAI)).toBe("12/08 00:05");
    expect(formatRecent(AT - 86_400_000, now, UTC)).toBe("12/06 16:05");
  });

  it("f_9_durations_pad_seconds_after_minutes", () => {
    expect(formatElapsed(9_400)).toBe("9s");
    expect(formatElapsed(64_000)).toBe("1m 04s");
    expect(formatElapsed(120_000)).toBe("2m");
    expect(formatElapsed(72 * 60_000 + 5_000)).toBe("1h 12m");
    expect(formatElapsed(2 * 3_600_000)).toBe("2h");
  });

  it("f_9_card_errors_show_the_message_without_the_code", () => {
    expect(errorText("CONFLICTING_REPORT_STATE: the report says progress")).toEqual({
      code: "CONFLICTING_REPORT_STATE",
      message: "the report says progress",
    });
    expect(errorText("plain words: no code")).toEqual({ code: null, message: "plain words: no code" });
  });
});
