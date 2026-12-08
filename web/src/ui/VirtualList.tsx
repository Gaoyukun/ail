import { useVirtualizer } from "@tanstack/react-virtual";
import { useCallback, useState, useSyncExternalStore } from "react";
import type { ReactNode } from "react";
import { useI18n } from "../i18n/index.ts";
import type { ListController } from "./list-controller.ts";
import { mountRef } from "./primitives.ts";
import { NEAR_START_PX, PIN_THRESHOLD_PX, createScrollAnchor } from "./scroll-anchor.ts";
import styles from "./virtual-list.module.css";

export interface VirtualListProps {
  readonly label: string;
  readonly count: number;
  readonly rowKey: (index: number) => string;
  readonly estimateSize: (index: number) => number;
  readonly renderRow: (index: number) => ReactNode;
  readonly onNearStart: () => void;
  readonly controller?: ListController;
  readonly foot?: ReactNode;
  readonly latestLabel?: string;
  readonly paddingStart?: number;
  readonly paddingEnd?: number;
}

export const VirtualList = ({
  label,
  count,
  rowKey,
  estimateSize,
  renderRow,
  onNearStart,
  controller,
  foot,
  latestLabel,
  paddingStart,
  paddingEnd,
}: VirtualListProps) => {
  const { t } = useI18n();
  const [anchor] = useState(createScrollAnchor);
  const pinned = useSyncExternalStore(anchor.subscribe, anchor.getState);
  const virtualizer = useVirtualizer<HTMLElement, HTMLDivElement>({
    count,
    getScrollElement: anchor.scrollElement,
    estimateSize,
    getItemKey: rowKey,
    overscan: 6,
    paddingStart: paddingStart ?? 0,
    paddingEnd: paddingEnd ?? 0,
    anchorTo: "end",
    followOnAppend: "auto",
    scrollEndThreshold: PIN_THRESHOLD_PX,
    onChange: (instance) => {
      anchor.settle();
      const range = instance.range;
      controller?.setRange(range === null ? null : { start: range.startIndex, end: range.endIndex });
      if (!anchor.getState() && instance.scrollOffset !== null && instance.scrollOffset <= NEAR_START_PX) {
        onNearStart();
      }
    },
  });
  const scrollRef = useCallback(
    (element: HTMLDivElement | null) => {
      if (element === null) {
        return undefined;
      }
      const unbind = anchor.bindScroll(element, virtualizer);
      const detach = controller?.attach({
        scrollToIndex: (index) => {
          anchor.release();
          virtualizer.scrollToIndex(index, { align: "start" });
        },
      });
      return () => {
        detach?.();
        unbind();
      };
    },
    [anchor, virtualizer, controller],
  );
  const contentRef = useCallback((element: HTMLDivElement | null) => mountRef(anchor.bindContent)(element), [anchor]);
  const latest = pinned ? null : (
    <button type="button" className={foot === undefined ? styles.latest : styles.latestPill} onClick={anchor.jumpToEnd} data-latest="">
      {latestLabel ?? t("list.latest")}
    </button>
  );
  return (
    <div className={styles.frame}>
      <div ref={scrollRef} className={styles.scroll} tabIndex={0} role="log" aria-label={label} data-pinned={pinned}>
        <div ref={contentRef} className={styles.content} style={{ height: virtualizer.getTotalSize() }}>
          {virtualizer.getVirtualItems().map((item) => (
            <div
              key={item.key}
              ref={virtualizer.measureElement}
              data-index={item.index}
              className={styles.row}
              style={{ transform: `translateY(${item.start}px)` }}
            >
              {renderRow(item.index)}
            </div>
          ))}
        </div>
      </div>
      {foot === undefined ? (
        latest
      ) : (
        <div className={styles.foot}>
          <div className={styles.footStart}>{foot}</div>
          {latest}
        </div>
      )}
    </div>
  );
};
