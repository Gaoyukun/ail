import { defineLocalText } from "../../i18n/index.ts";
import { defineArea } from "../../ui/contributions.ts";
import { RouterPanel } from "./RouterPanel.tsx";
import { ROUTER_WORDS } from "./words.ts";

export const area = defineArea({
  area: "router",
  rightTabs: [
    {
      id: "router",
      order: 20,
      title: defineLocalText(ROUTER_WORDS, "router.title"),
      about: defineLocalText(ROUTER_WORDS, "router.about"),
      Content: RouterPanel,
    },
  ],
});
