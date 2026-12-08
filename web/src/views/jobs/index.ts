import { defineArea } from "../../ui/contributions.ts";
import { JobTab } from "./JobTab.tsx";

export const area = defineArea({
  area: "jobs",
  views: [{ view: "job", Content: JobTab }],
});
