import type { ReactNode } from "react";
import { useAccessMode } from "../runtime/react.tsx";

export const ControlOnly = ({ children }: { readonly children: ReactNode }) =>
  useAccessMode() === "control" ? children : null;
