import * as RadixDialog from "@radix-ui/react-dialog";
import * as RadixMenu from "@radix-ui/react-dropdown-menu";
import * as RadixPopover from "@radix-ui/react-popover";
import * as RadixSelect from "@radix-ui/react-select";
import * as RadixTooltip from "@radix-ui/react-tooltip";
import type { ReactElement, ReactNode } from "react";
import { useI18n } from "../i18n/index.ts";
import styles from "./overlays.module.css";

export interface DialogProps {
  readonly open: boolean;
  readonly onOpenChange: (open: boolean) => void;
  readonly title: ReactNode;
  readonly description?: ReactNode;
  readonly children?: ReactNode;
}

export const Dialog = ({ open, onOpenChange, title, description, children }: DialogProps) => (
  <RadixDialog.Root open={open} onOpenChange={onOpenChange}>
    <RadixDialog.Portal>
      <RadixDialog.Overlay className={styles.backdrop} />
      <RadixDialog.Content
        className={styles.dialog}
        {...(description === undefined ? { "aria-describedby": undefined } : {})}
      >
        <RadixDialog.Title className={styles.title}>{title}</RadixDialog.Title>
        {description === undefined ? null : (
          <RadixDialog.Description className={styles.description}>{description}</RadixDialog.Description>
        )}
        {children}
      </RadixDialog.Content>
    </RadixDialog.Portal>
  </RadixDialog.Root>
);

export interface SheetProps {
  readonly open: boolean;
  readonly onOpenChange: (open: boolean) => void;
  readonly side: "left" | "center" | "right";
  readonly title: string;
  readonly children?: ReactNode;
}

export const Sheet = ({ open, onOpenChange, side, title, children }: SheetProps) => {
  const { t } = useI18n();
  return (
    <RadixDialog.Root open={open} onOpenChange={onOpenChange} modal={false}>
      <RadixDialog.Portal>
        <RadixDialog.Content
          className={styles.sheet}
          data-side={side}
          aria-describedby={undefined}
          onOpenAutoFocus={(event) => event.preventDefault()}
        >
          <header className={styles.sheetBar}>
            <RadixDialog.Title className={styles.sheetTitle}>{title}</RadixDialog.Title>
            <RadixDialog.Close className={styles.sheetClose}>{t("common.close")}</RadixDialog.Close>
          </header>
          <div className={styles.sheetBody}>{children}</div>
        </RadixDialog.Content>
      </RadixDialog.Portal>
    </RadixDialog.Root>
  );
};

export interface FullScreenProps {
  readonly open: boolean;
  readonly onOpenChange: (open: boolean) => void;
  readonly title: string;
  readonly children?: ReactNode;
}

export const FullScreen = ({ open, onOpenChange, title, children }: FullScreenProps) => {
  const { t } = useI18n();
  return (
    <RadixDialog.Root open={open} onOpenChange={onOpenChange}>
      <RadixDialog.Portal>
        <RadixDialog.Content className={styles.fullscreen} aria-describedby={undefined} data-interactive="" data-fullscreen="">
          <header className={styles.sheetBar}>
            <RadixDialog.Title className={styles.sheetTitle}>{title}</RadixDialog.Title>
            <RadixDialog.Close className={styles.sheetClose} data-fullscreen-close="">
              {t("common.close")}
            </RadixDialog.Close>
          </header>
          <div className={styles.fullscreenBody}>{children}</div>
        </RadixDialog.Content>
      </RadixDialog.Portal>
    </RadixDialog.Root>
  );
};

export interface ConfirmDialogProps {
  readonly open: boolean;
  readonly title: ReactNode;
  readonly message: ReactNode;
  readonly confirmLabel?: string;
  readonly cancelLabel?: string;
  readonly onConfirm: () => void;
  readonly onCancel: () => void;
}

export const ConfirmDialog = ({ open, title, message, confirmLabel, cancelLabel, onConfirm, onCancel }: ConfirmDialogProps) => {
  const { t } = useI18n();
  return (
    <Dialog
      open={open}
      onOpenChange={(next) => {
        if (!next) {
          onCancel();
        }
      }}
      title={title}
      description={message}
    >
      <div className={styles.actions}>
        <button type="button" onClick={onCancel}>
          {cancelLabel ?? t("common.cancel")}
        </button>
        <button type="button" data-variant="primary" onClick={onConfirm}>
          {confirmLabel ?? t("common.confirm")}
        </button>
      </div>
    </Dialog>
  );
};

export interface PopoverProps {
  readonly open?: boolean;
  readonly onOpenChange?: (open: boolean) => void;
  readonly trigger: ReactElement;
  readonly children: ReactNode;
  readonly align?: "start" | "center" | "end";
  readonly onOpenAutoFocus?: (event: Event) => void;
}

export const Popover = ({ open, onOpenChange, trigger, children, align = "center", onOpenAutoFocus }: PopoverProps) => (
  <RadixPopover.Root {...(open === undefined ? {} : { open })} {...(onOpenChange === undefined ? {} : { onOpenChange })}>
    <RadixPopover.Trigger asChild>{trigger}</RadixPopover.Trigger>
    <RadixPopover.Portal>
      <RadixPopover.Content className={styles.popover} sideOffset={4} align={align} {...(onOpenAutoFocus === undefined ? {} : { onOpenAutoFocus })}>
        {children}
      </RadixPopover.Content>
    </RadixPopover.Portal>
  </RadixPopover.Root>
);

export interface MenuItem {
  readonly id: string;
  readonly label: ReactNode;
  readonly disabled?: boolean;
  readonly onSelect: () => void;
}

export interface DropdownMenuProps {
  readonly trigger: ReactElement;
  readonly items: readonly MenuItem[];
  readonly heading?: ReactNode;
  readonly open?: boolean;
  readonly onOpenChange?: (open: boolean) => void;
}

export const DropdownMenu = ({ trigger, items, heading, open, onOpenChange }: DropdownMenuProps) => (
  <RadixMenu.Root {...(open === undefined ? {} : { open })} {...(onOpenChange === undefined ? {} : { onOpenChange })}>
    <RadixMenu.Trigger asChild>{trigger}</RadixMenu.Trigger>
    <RadixMenu.Portal>
      <RadixMenu.Content className={styles.menu} sideOffset={4} align="start">
        {heading === undefined ? null : <RadixMenu.Label className={styles.menuLabel}>{heading}</RadixMenu.Label>}
        {items.map((item) => (
          <RadixMenu.Item
            key={item.id}
            className={styles.item}
            disabled={item.disabled ?? false}
            onSelect={() => item.onSelect()}
          >
            {item.label}
          </RadixMenu.Item>
        ))}
      </RadixMenu.Content>
    </RadixMenu.Portal>
  </RadixMenu.Root>
);

export interface SelectOption {
  readonly value: string;
  readonly label: ReactNode;
}

export interface SelectProps {
  readonly label: string;
  readonly value: string;
  readonly options: readonly SelectOption[];
  readonly onValueChange: (value: string) => void;
  readonly disabled?: boolean;
}

export const Select = ({ label, value, options, onValueChange, disabled }: SelectProps) => (
  <RadixSelect.Root value={value} onValueChange={onValueChange} disabled={disabled ?? false}>
    <RadixSelect.Trigger className={styles.selectTrigger} aria-label={label}>
      <RadixSelect.Value />
    </RadixSelect.Trigger>
    <RadixSelect.Portal>
      <RadixSelect.Content className={styles.select} position="popper" sideOffset={4}>
        <RadixSelect.Viewport>
          {options.map((option) => (
            <RadixSelect.Item key={option.value} value={option.value} className={styles.item}>
              <RadixSelect.ItemText>{option.label}</RadixSelect.ItemText>
            </RadixSelect.Item>
          ))}
        </RadixSelect.Viewport>
      </RadixSelect.Content>
    </RadixSelect.Portal>
  </RadixSelect.Root>
);

export interface TooltipProps {
  readonly content: ReactNode;
  readonly children: ReactElement;
  readonly side?: "top" | "right" | "bottom" | "left";
}

export const Tooltip = ({ content, children, side }: TooltipProps) => (
  <RadixTooltip.Provider delayDuration={300}>
    <RadixTooltip.Root>
      <RadixTooltip.Trigger asChild>{children}</RadixTooltip.Trigger>
      <RadixTooltip.Portal>
        <RadixTooltip.Content className={styles.tooltip} sideOffset={8} side={side ?? "top"}>
          {content}
        </RadixTooltip.Content>
      </RadixTooltip.Portal>
    </RadixTooltip.Root>
  </RadixTooltip.Provider>
);
