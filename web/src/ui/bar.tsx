import { createContext, use } from "react";
import type { ReactNode } from "react";
import { createPortal } from "react-dom";

export const ControlBarContext = createContext<HTMLElement | null>(null);

export const ControlBarEndContext = createContext<HTMLElement | null>(null);

export const ControlBar = ({ children }: { readonly children: ReactNode }) => {
  const slot = use(ControlBarContext);
  return slot === null ? null : createPortal(children, slot);
};

export const ControlBarEnd = ({ children }: { readonly children: ReactNode }) => {
  const slot = use(ControlBarEndContext);
  return slot === null ? null : createPortal(children, slot);
};

export const PanelBar = ({
  children,
  fallbackClassName,
}: {
  readonly children: ReactNode;
  readonly fallbackClassName?: string;
}) => {
  const slot = use(ControlBarContext);
  return slot === null ? <div className={fallbackClassName}>{children}</div> : createPortal(children, slot);
};

const LineIcon = ({ children }: { readonly children: ReactNode }) => (
  <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
    {children}
  </svg>
);

export const PlusIcon = () => (
  <LineIcon>
    <path d="M12 5v14M5 12h14" />
  </LineIcon>
);

export const OpenAloneIcon = () => (
  <LineIcon>
    <path d="M14 4h6v6M20 4l-9 9M18 14v5a1 1 0 0 1-1 1H5a1 1 0 0 1-1-1V7a1 1 0 0 1 1-1h5" />
  </LineIcon>
);

export const GearIcon = () => (
  <LineIcon>
    <circle cx="12" cy="12" r="3" />
    <path d="M19.4 15a1.7 1.7 0 0 0 .3 1.8l.1.1a2 2 0 1 1-2.8 2.8l-.1-.1a1.7 1.7 0 0 0-1.8-.3 1.7 1.7 0 0 0-1 1.5V21a2 2 0 1 1-4 0v-.1a1.7 1.7 0 0 0-1.1-1.5 1.7 1.7 0 0 0-1.8.3l-.1.1a2 2 0 1 1-2.8-2.8l.1-.1a1.7 1.7 0 0 0 .3-1.8 1.7 1.7 0 0 0-1.5-1H3a2 2 0 1 1 0-4h.1a1.7 1.7 0 0 0 1.5-1.1 1.7 1.7 0 0 0-.3-1.8l-.1-.1a2 2 0 1 1 2.8-2.8l.1.1a1.7 1.7 0 0 0 1.8.3H9a1.7 1.7 0 0 0 1-1.5V3a2 2 0 1 1 4 0v.1a1.7 1.7 0 0 0 1 1.5 1.7 1.7 0 0 0 1.8-.3l.1-.1a2 2 0 1 1 2.8 2.8l-.1.1a1.7 1.7 0 0 0-.3 1.8V9a1.7 1.7 0 0 0 1.5 1H21a2 2 0 1 1 0 4h-.1a1.7 1.7 0 0 0-1.5 1z" />
  </LineIcon>
);

export const PanelIcon = ({ side }: { readonly side: "left" | "right" }) => (
  <LineIcon>
    <rect x="3" y="4" width="18" height="16" rx="2" />
    <path d={side === "left" ? "M9 4v16" : "M15 4v16"} />
  </LineIcon>
);

export const PinIcon = () => (
  <LineIcon>
    <path d="M9 4h6l-1 6 3 3H7l3-3-1-6zM12 13v7" />
  </LineIcon>
);

export const BubbleIcon = () => (
  <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" aria-hidden="true">
    <path d="M4 5h16v11H9l-5 4z" />
  </svg>
);
