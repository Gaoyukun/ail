import { createContext, use, useCallback } from "react";
import type { ReactNode } from "react";
import { useI18n } from "../i18n/index.ts";
import { useLayout, useLayoutState } from "../runtime/react.tsx";
import type { Region, RegionHost } from "../runtime/react.tsx";
import { ErrorBoundary } from "../ui/ErrorBoundary.tsx";
import { mountRef } from "../ui/primitives.ts";
import { CenterContent } from "./Center.tsx";
import { LeftContent } from "./Left.tsx";
import { RightContent } from "./Right.tsx";
import styles from "./shell.module.css";

export const RegionHostContext = createContext<RegionHost>("layout");

export const RegionFrame = ({ region, children }: { readonly region: Region; readonly children: ReactNode }) => {
  const layout = useLayout();
  const host = use(RegionHostContext);
  const { t } = useI18n();
  const label = t(`region.${region}`);
  const focusSeq = useLayoutState((state) => (state.focus?.region === region ? state.focus.seq : 0));
  const ref = useCallback(
    mountRef<HTMLElement>((element) => {
      const release = layout.mount(region, host);
      if (focusSeq > 0) {
        element.focus({ preventScroll: true });
        layout.focused({ region, seq: focusSeq });
      }
      return release;
    }),
    [layout, region, host, focusSeq],
  );
  return (
    <section ref={ref} tabIndex={-1} aria-label={label} data-region={region} className={styles.region}>
      <ErrorBoundary owner={label}>{children}</ErrorBoundary>
    </section>
  );
};

export const LeftRegion = () => (
  <RegionFrame region="left">
    <LeftContent />
  </RegionFrame>
);

export const CenterRegion = () => (
  <RegionFrame region="center">
    <CenterContent />
  </RegionFrame>
);

export const RightRegion = () => (
  <RegionFrame region="right">
    <RightContent />
  </RegionFrame>
);

export const RegionOf = ({ region }: { readonly region: Region }) => {
  switch (region) {
    case "left":
      return <LeftRegion />;
    case "center":
      return <CenterRegion />;
    case "right":
      return <RightRegion />;
  }
};
