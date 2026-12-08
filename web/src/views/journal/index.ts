import { defineArea } from "../../ui/contributions.ts";
import { JournalTab } from "./JournalTab.tsx";

export const area = defineArea({
  area: "journal",
  views: [{ view: "journal", Content: JournalTab }],
});
