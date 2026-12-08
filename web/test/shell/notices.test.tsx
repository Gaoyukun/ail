import { describe, expect, it } from "vitest";
import { Notices } from "../../src/shell/Notices.tsx";
import { mountView, reply } from "../views/desk.tsx";

const shellState = (url: URL): unknown => {
  switch (url.searchParams.get("objects")) {
    case "global":
      return {
        entries: [
          { object: "global", key: "language", value: "zh", version: 1, updated_us: 1 },
          { object: "global", key: "chat_tabs", value: 1, version: 2, updated_us: 1 },
        ],
      };
    case "layout":
      return reply(500, "IO", "disk unreadable");
    default:
      return { entries: [] };
  }
};

describe("f_7_notices", () => {
  it("f_7_notices_name_every_unreadable_shell_preference_with_code_and_text", async () => {
    const bench = await mountView(<Notices />, { "GET /api/state/shell": shellState });
    const contract = await bench.find('[data-notice="read:preferences:shell/global/chat_tabs"]');
    const read = await bench.find('[data-notice="read:preferences:shell/layout/columns,shell/layout/right_tab"]');
    expect(contract.getAttribute("role")).toBe("alert");
    expect(contract.querySelector("[data-states]")?.textContent).toBe("shell/global/chat_tabs");
    expect(read.getAttribute("role")).toBe("alert");
    expect(read.textContent).toContain("IO");
    expect(read.textContent).toContain("disk unreadable");
    expect([...bench.container.querySelectorAll('[data-notice^="read:preferences"]')]).toHaveLength(2);
  });
});
