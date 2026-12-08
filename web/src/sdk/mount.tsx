import type { ReactNode } from "react";
import { PluginErrorBoundary } from "./boundary.tsx";
import { PluginMountContext } from "./host.ts";

export const PluginMount = ({
  pluginId,
  surface,
  children,
}: {
  readonly pluginId: string;
  readonly surface: string;
  readonly children: ReactNode;
}) => (
  <PluginMountContext value={pluginId}>
    <PluginErrorBoundary pluginId={pluginId} surface={surface}>
      {children}
    </PluginErrorBoundary>
  </PluginMountContext>
);
