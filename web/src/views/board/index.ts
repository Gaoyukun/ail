import { defineLocalText } from "../../i18n/index.ts";
import { defineArea } from "../../ui/contributions.ts";
import { LaunchAction } from "../../ui/LaunchGoal.tsx";
import { BoardPanel } from "./BoardPanel.tsx";
import { BOARD_WORDS } from "./words.ts";

export const area = defineArea({
  area: "board",
  rightTabs: [
    {
      id: "board",
      order: 10,
      title: defineLocalText(BOARD_WORDS, "board.title"),
      about: defineLocalText(BOARD_WORDS, "board.about"),
      Content: BoardPanel,
      Actions: LaunchAction,
    },
  ],
});
