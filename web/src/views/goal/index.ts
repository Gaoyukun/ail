import { defineArea } from "../../ui/contributions.ts";
import { GoalList } from "./GoalList.tsx";
import { GoalTab } from "./GoalTab.tsx";

export const area = defineArea({
  area: "goal",
  views: [{ view: "goal", Content: GoalTab }],
  classes: [{ id: "goal", Empty: GoalList }],
});
