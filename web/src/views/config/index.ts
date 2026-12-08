import { defineArea } from "../../ui/contributions.ts";
import { ConfigTab } from "./ConfigTab.tsx";

export const area = defineArea({
  area: "config",
  pages: [{ id: "config", Content: ConfigTab }],
});
