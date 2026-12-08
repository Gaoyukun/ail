import { useState } from "react";
import type { PointerEvent } from "react";
import { useI18n } from "../i18n/index.ts";
import { COLUMN_MIN, useColumns, useLayout, useLayoutState, useViewport } from "../runtime/react.tsx";
import type { Columns, Side } from "../runtime/react.tsx";
import { PanelIcon } from "../ui/bar.tsx";
import { CenterContent } from "./Center.tsx";
import { LeftRegion, RegionFrame, RightRegion } from "./regions.tsx";
import { ThreeScreen } from "./Screens.tsx";
import styles from "./desk.module.css";

const RESIZER_PX = 6;

export const widthWithin = (columns: Columns, side: Side, wanted: number, room: number): number => {
  const other = side === "left" ? columns.right : columns.left;
  const taken = (other.open ? other.width : 0) + COLUMN_MIN.center + 2 * RESIZER_PX;
  return Math.round(Math.max(COLUMN_MIN[side], Math.min(wanted, room - taken)));
};

const useSideOpen = (side: Side): boolean => {
  const narrow = useViewport() === "narrow";
  const screen = useLayoutState((state) => state.screen);
  const columns = useColumns();
  return narrow ? screen === side : columns[side].open;
};

export const PanelToggle = ({ side }: { readonly side: Side }) => {
  const { t } = useI18n();
  const layout = useLayout();
  const open = useSideOpen(side);
  const label = t(open ? `region.close_${side}` : `region.open_${side}`);
  return (
    <button
      type="button"
      className={styles.toggle}
      data-side={side}
      data-toggle={side}
      aria-expanded={open}
      aria-label={label}
      title={label}
      onClick={() => layout.toggle(side)}
    >
      <PanelIcon side={side} />
    </button>
  );
};

interface Drag {
  readonly pointer: number;
  readonly x: number;
  readonly width: number;
}

const Resizer = ({ side }: { readonly side: Side }) => {
  const { t } = useI18n();
  const layout = useLayout();
  const [drag, setDrag] = useState<Drag | null>(null);
  const follow = (event: PointerEvent<HTMLDivElement>, from: Drag): Columns => {
    const columns = layout.columns.getState();
    const moved = event.clientX - from.x;
    const room = event.currentTarget.closest("[data-desk]")?.clientWidth ?? 0;
    const width = widthWithin(columns, side, side === "left" ? from.width + moved : from.width - moved, room);
    return { ...columns, [side]: { ...columns[side], width } };
  };
  const finish = (event: PointerEvent<HTMLDivElement>): void => {
    if (drag === null || drag.pointer !== event.pointerId) {
      return;
    }
    setDrag(null);
    layout.columns.commit(follow(event, drag));
  };
  return (
    <div
      role="separator"
      aria-orientation="vertical"
      aria-label={t(`region.resize_${side}`)}
      className={styles.resizer}
      data-resizer={side}
      data-dragging={drag !== null}
      onPointerDown={(event) => {
        event.preventDefault();
        event.currentTarget.setPointerCapture(event.pointerId);
        setDrag({ pointer: event.pointerId, x: event.clientX, width: layout.columns.getState()[side].width });
      }}
      onPointerMove={(event) => {
        if (drag !== null && drag.pointer === event.pointerId) {
          layout.columns.set(follow(event, drag));
        }
      }}
      onPointerUp={finish}
      onPointerCancel={finish}
    />
  );
};

const SideColumn = ({ side }: { readonly side: Side }) => {
  const { t } = useI18n();
  const columns = useColumns();
  const column = columns[side];
  return (
    <aside className={styles.side} data-side={side} aria-label={t(`region.panel_${side}`)} hidden={!column.open} style={{ width: column.width }}>
      {side === "left" ? <LeftRegion /> : <RightRegion />}
      <Resizer side={side} />
    </aside>
  );
};

const Center = () => (
  <RegionFrame region="center">
    <CenterContent>
      <PanelToggle side="left" />
      <PanelToggle side="right" />
    </CenterContent>
  </RegionFrame>
);

const ColumnsDesk = () => (
  <div className={styles.desk} data-desk="">
    <SideColumn side="left" />
    <div className={styles.center}>
      <Center />
    </div>
    <SideColumn side="right" />
  </div>
);

const Narrow = () => (
  <ThreeScreen
    left={
      <>
        <LeftRegion />
        <PanelToggle side="left" />
      </>
    }
    center={<Center />}
    right={
      <>
        <RightRegion />
        <PanelToggle side="right" />
      </>
    }
  />
);

export const SkinDesk = () => (useViewport() === "narrow" ? <Narrow /> : <ColumnsDesk />);
