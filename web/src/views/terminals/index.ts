import { defineLocalText } from "../../i18n/index.ts";
import { defineArea } from "../../ui/contributions.ts";
import { BashEmpty, TerminalsPanel } from "./TerminalsPanel.tsx";
import { TerminalTab } from "./TerminalTab.tsx";
import { TERMINAL_WORDS } from "./words.ts";

export const area = defineArea({
  area: "terminals",
  views: [{ view: "terminal", Content: TerminalTab }],
  classes: [{ id: "bash", Empty: BashEmpty }],
  rightTabs: [
    {
      id: "terminals",
      order: 50,
      title: defineLocalText(TERMINAL_WORDS, "terminals.right"),
      about: defineLocalText(TERMINAL_WORDS, "terminals.about"),
      Content: TerminalsPanel,
      controlOnly: true,
    },
  ],
});
