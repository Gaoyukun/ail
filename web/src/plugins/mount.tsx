import type { ComponentType } from "react";
import { PluginMount } from "../sdk/mount.tsx";

export const themeRoot = (pluginId: string, themeId: string, Root: ComponentType): ComponentType => {
  const ThemeRoot = () => (
    <PluginMount pluginId={pluginId} surface={`theme:${themeId}`}>
      <Root />
    </PluginMount>
  );
  return ThemeRoot;
};
