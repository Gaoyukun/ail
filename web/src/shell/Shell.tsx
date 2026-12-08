import { useI18n, wordsFor } from "../i18n/index.ts";
import {
  REGIONS,
  useAccessMode,
  useLayout,
  useLayoutState,
  useShellMode,
  useViewport,
  useWorkspace,
  useWorkspaceState,
} from "../runtime/react.tsx";
import type { ShellTheme, SoloClassId } from "../runtime/react.tsx";
import { ShellRegionsContext } from "../sdk/host.ts";
import type { ShellRegions } from "../sdk/host.ts";
import { ErrorAlert } from "../ui/ErrorAlert.tsx";
import type { Registry } from "../ui/contributions.ts";
import { Sheet } from "../ui/overlays.tsx";
import { ClassFrame } from "./Center.tsx";
import { SkinDesk } from "./Desk.tsx";
import { Notices } from "./Notices.tsx";
import { Page } from "./Page.tsx";
import { InvalidPanel, PanelAlone } from "./Right.tsx";
import { CenterRegion, LeftRegion, RegionFrame, RegionHostContext, RegionOf, RightRegion } from "./regions.tsx";
import { RegistryContext } from "./registry.tsx";
import { ThreeScreen } from "./Screens.tsx";
import styles from "./shell.module.css";

const RegionSwitcher = () => {
  const { t } = useI18n();
  const layout = useLayout();
  const screen = useLayoutState((state) => state.screen);
  return (
    <nav className={styles.switcher} aria-label={t("shell.regions")}>
      {REGIONS.map((region, index) => (
        <button
          key={region}
          type="button"
          aria-pressed={screen === region}
          aria-keyshortcuts={`Alt+${String(index + 1)}`}
          data-switch={region}
          onClick={() => layout.request(region)}
        >
          {t(`region.${region}`)}
        </button>
      ))}
    </nav>
  );
};

const RegionOverlay = () => {
  const { t } = useI18n();
  const layout = useLayout();
  const overlay = useLayoutState((state) => state.overlay);
  return (
    <Sheet
      open={overlay !== null}
      onOpenChange={(open) => {
        if (!open) {
          layout.closeOverlay();
        }
      }}
      side={overlay ?? "center"}
      title={overlay === null ? "" : t(`region.${overlay}`)}
    >
      <RegionHostContext value="overlay">{overlay === null ? null : <RegionOf region={overlay} />}</RegionHostContext>
    </Sheet>
  );
};

const ThemeLayout = ({ theme }: { readonly theme: Extract<ShellTheme, { readonly layout: "world" | "custom" }> }) => (
  <div className={styles.root} data-theme-root={theme.id}>
    <theme.Root />
    <RegionSwitcher />
  </div>
);

const DeskLayout = () => {
  const theme = useLayoutState((state) => state.theme);
  return theme.layout === "skin" ? <SkinDesk /> : <ThemeLayout key={theme.id} theme={theme} />;
};

const DeskWithPages = () => {
  const page = useWorkspaceState((state) => state.page);
  return (
    <>
      <div className={styles.fill} hidden={page !== null}>
        <DeskLayout />
      </div>
      {page === null ? null : <Page page={page} alone={false} />}
    </>
  );
};

const Solo = ({ classId }: { readonly classId: SoloClassId | null }) => {
  const workspace = useWorkspace();
  const page = useWorkspaceState((state) => state.page);
  const front = useWorkspaceState((state) => state.front);
  const shown = useWorkspaceState(() => workspace.frontTarget() !== null);
  if (page !== null) {
    return <Page page={page} alone />;
  }
  if (front === null || (classId === null && !shown)) {
    return <DeskWithPages />;
  }
  return (
    <RegionFrame region="center">
      <ClassFrame key={front} classId={front} alone />
    </RegionFrame>
  );
};

const ShellBody = () => {
  const mode = useShellMode();
  switch (mode.kind) {
    case "panel":
      return <PanelAlone id={mode.id} />;
    case "invalid":
      return <InvalidPanel query="solo" id={mode.id} />;
    case "solo":
      return <Solo classId={mode.classId} />;
    case "desk":
      return <DeskWithPages />;
  }
};

const ShellLayout = () => {
  const viewport = useViewport();
  const mode = useShellMode();
  const layout = useLayoutState((state) => state.theme.layout);
  const accessMode = useAccessMode();
  return (
    <div className={styles.shell} data-viewport={viewport} data-mode={mode.kind} data-layout={layout} data-access-mode={accessMode}>
      <Notices />
      <main className={styles.main}>
        <ShellBody />
      </main>
      <RegionOverlay />
    </div>
  );
};

const SHELL_REGIONS: ShellRegions = Object.freeze({ LeftRegion, CenterRegion, RightRegion, ThreeScreen });

export const Shell = ({ registry }: { readonly registry: Registry }) => (
  <RegistryContext value={registry}>
    <ShellRegionsContext value={SHELL_REGIONS}>
      <ShellLayout />
    </ShellRegionsContext>
  </RegistryContext>
);

export const BootFailure = ({ error }: { readonly error: unknown }) => {
  const { t } = wordsFor("zh");
  return (
    <main className={styles.failure}>
      <h1 className={styles.title}>{t("shell.boot_failed")}</h1>
      <ErrorAlert error={error} />
    </main>
  );
};
