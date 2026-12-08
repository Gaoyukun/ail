import { createContext, use } from "react";
import type { ComponentType } from "react";
import type { AccessMode, InteractionWindow, Viewport, WorldSnapshot } from "../domain/model.ts";
import type { Commands, PluginStateValue, SchemaLike, ThreeScreenProps } from "./types.ts";

export interface HostStore<T> {
  readonly subscribe: (listener: () => void) => () => void;
  readonly getState: () => T;
}

export interface PluginStateAccess {
  readonly subscribe: (listener: () => void) => () => void;
  readonly read: <T>(schema: SchemaLike<T>, initial: T) => PluginStateValue<T>;
}

export interface RenderCrash {
  readonly pluginId: string;
  readonly surface: string;
  readonly message: string;
}

export interface SdkHost {
  readonly accessMode: AccessMode;
  readonly world: HostStore<WorldSnapshot>;
  readonly interactions: HostStore<InteractionWindow>;
  readonly commands: Commands;
  readonly viewport: HostStore<Viewport>;
  readonly pluginState: (pluginId: string, key: string) => PluginStateAccess;
  readonly reportCrash: (crash: RenderCrash) => void;
}

export interface ShellRegions {
  readonly LeftRegion: ComponentType;
  readonly CenterRegion: ComponentType;
  readonly RightRegion: ComponentType;
  readonly ThreeScreen: ComponentType<ThreeScreenProps>;
}

export const SdkHostContext = createContext<SdkHost | null>(null);

export const ShellRegionsContext = createContext<ShellRegions | null>(null);

export const PluginMountContext = createContext<string | null>(null);

export const useSdkHost = (): SdkHost => {
  const host = use(SdkHostContext);
  if (host === null) {
    throw new Error("@ail/ui-sdk is used outside the aiL shell: no SDK host is provided");
  }
  return host;
};

export const useShellRegions = (component: string): ShellRegions => {
  const regions = use(ShellRegionsContext);
  if (regions === null) {
    throw new Error(`${component} is rendered outside the aiL shell layout`);
  }
  return regions;
};
