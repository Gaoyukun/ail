import * as RadixPopover from "@radix-ui/react-popover";
import type { ReactElement, ReactNode } from "react";
import styles from "./anchored.module.css";

export interface AnchoredPopoverProps {
  readonly open: boolean;
  readonly onOpenChange: (open: boolean) => void;
  readonly trigger: ReactElement;
  readonly label: string;
  readonly role?: "dialog" | "region";
  readonly side?: "top" | "bottom";
  readonly align?: "start" | "end";
  readonly size?: "menu" | "search" | "wide";
  readonly sideOffset?: number;
  readonly flush?: boolean;
  readonly children: ReactNode;
}

export const AnchoredPopover = ({ open, onOpenChange, trigger, label, role, side, align, size, sideOffset, flush, children }: AnchoredPopoverProps) => (
  <RadixPopover.Root open={open} onOpenChange={onOpenChange}>
    <RadixPopover.Trigger asChild>{trigger}</RadixPopover.Trigger>
    <RadixPopover.Portal>
      <RadixPopover.Content
        className={styles.panel}
        data-size={size ?? "default"}
        data-flush={flush === true ? "" : undefined}
        side={side ?? "top"}
        align={align ?? "start"}
        sideOffset={sideOffset ?? 6}
        collisionPadding={8}
        role={role ?? "dialog"}
        aria-label={label}
      >
        {children}
      </RadixPopover.Content>
    </RadixPopover.Portal>
  </RadixPopover.Root>
);
