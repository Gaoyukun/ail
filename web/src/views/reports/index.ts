import { defineLocalText } from "../../i18n/index.ts";
import { defineArea } from "../../ui/contributions.ts";
import { ReportTab } from "./ReportTab.tsx";
import { ReportsEmpty, ReportsPanel } from "./ReportsPanel.tsx";
import { REPORT_WORDS } from "./words.ts";

export const area = defineArea({
  area: "reports",
  views: [{ view: "report", Content: ReportTab }],
  classes: [
    { id: "review", Empty: ReportsEmpty },
    { id: "presentation", Empty: ReportsEmpty },
  ],
  rightTabs: [
    {
      id: "reports",
      order: 30,
      title: defineLocalText(REPORT_WORDS, "reports.recall"),
      about: defineLocalText(REPORT_WORDS, "reports.about"),
      Content: ReportsPanel,
    },
  ],
});
