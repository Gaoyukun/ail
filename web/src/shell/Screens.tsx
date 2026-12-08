import { useCallback } from "react";
import type { ReactNode } from "react";
import { useI18n } from "../i18n/index.ts";
import { useLayout, useLayoutState, useRuntime } from "../runtime/react.tsx";
import { mountRef } from "../ui/primitives.ts";
import { attachSwipe } from "./gesture.ts";
import styles from "./screens.module.css";

export interface ThreeScreenProps {
  readonly left: ReactNode;
  readonly center: ReactNode;
  readonly right: ReactNode;
}

export const ThreeScreen = ({ left, center, right }: ThreeScreenProps) => {
  const { t } = useI18n();
  const layout = useLayout();
  const { hasSelection } = useRuntime();
  const screen = useLayoutState((state) => state.screen);
  const ref = useCallback(
    mountRef<HTMLDivElement>((element) => attachSwipe(element, () => !hasSelection(), layout.step)),
    [layout, hasSelection],
  );
  return (
    <div ref={ref} className={styles.screens} data-screen={screen}>
      <div className={styles.middle} inert={screen !== "center"} data-screen-slot="center">
        {center}
      </div>
      <aside className={styles.overlay} data-side="left" aria-label={t("region.panel_left")} data-open={screen === "left"} inert={screen !== "left"} data-screen-slot="left">
        {left}
      </aside>
      <aside className={styles.overlay} data-side="right" aria-label={t("region.panel_right")} data-open={screen === "right"} inert={screen !== "right"} data-screen-slot="right">
        {right}
      </aside>
    </div>
  );
};
