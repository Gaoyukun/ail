import type { ReactNode } from "react";
import { useI18n } from "../i18n/index.ts";
import { useWorkspace } from "../runtime/react.tsx";
import { ControlBar } from "./bar.tsx";
import styles from "./bar.module.css";
import { useNavigation } from "./primitives.ts";

export const GoalSwitch = ({ current, children }: { readonly current: "list" | "journal"; readonly children?: ReactNode }) => {
  const { t } = useI18n();
  const navigate = useNavigation();
  const workspace = useWorkspace();
  return (
    <ControlBar>
      <span className={styles.goalSwitch} role="group" aria-label={t("class.goal")}>
        <button type="button" aria-pressed={current === "list"} data-goal-switch="list" onClick={() => workspace.showEmpty("goal")}>
          {t("shell.goal_list")}
        </button>
        <button type="button" aria-pressed={current === "journal"} data-goal-switch="journal" onClick={() => navigate({ view: "journal" })}>
          {t("shell.journal")}
        </button>
      </span>
      {children}
    </ControlBar>
  );
};
