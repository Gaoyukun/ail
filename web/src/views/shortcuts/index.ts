import { defineLocalText } from "../../i18n/index.ts";
import { defineArea } from "../../ui/contributions.ts";
import { ShortcutsPanel } from "./ShortcutsPanel.tsx";
import { SHORTCUT_WORDS } from "./words.ts";

export const area = defineArea({
  area: "shortcuts",
  rightTabs: [
    {
      id: "shortcuts",
      order: 40,
      title: defineLocalText(SHORTCUT_WORDS, "shortcuts.tab"),
      about: defineLocalText(SHORTCUT_WORDS, "shortcuts.about"),
      Content: ShortcutsPanel,
      controlOnly: true,
    },
  ],
});
