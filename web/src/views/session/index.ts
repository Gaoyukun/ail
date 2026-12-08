import { defineArea } from "../../ui/contributions.ts";
import { SessionNew } from "./SessionNew.tsx";
import { SessionTab } from "./SessionTab.tsx";

export const area = defineArea({
  area: "session",
  views: [{ view: "session", Content: SessionTab }],
  classes: [{ id: "session", Empty: SessionNew }],
});
