import type { AnyRoute, DeskClient, InputOf, OutputOf } from "./desk-client.ts";
import type { Navigation, ViewTarget } from "./model.ts";
import { checkViewTarget } from "./navigation.ts";
import type { RouteStore } from "./route-store.ts";
import { WRITE_ROUTES } from "./routes.ts";

export type { Navigation };

export const createNavigation = (route: Pick<RouteStore, "navigate">): Navigation =>
  Object.freeze({ openView: (target: ViewTarget) => route.navigate(checkViewTarget(target)) });

type WriteRoutes = typeof WRITE_ROUTES;

export type Command<T extends AnyRoute> = (input: InputOf<T>) => Promise<OutputOf<T>>;

export type DeskCommands = { readonly [Name in keyof WriteRoutes]: Command<WriteRoutes[Name]> };

export const createDeskCommands = (desk: DeskClient): DeskCommands | null => {
  if (desk.accessMode === "readonly") {
    return null;
  }
  const commands: Record<string, (input: InputOf<AnyRoute>) => Promise<unknown>> = {};
  for (const [name, route] of Object.entries(WRITE_ROUTES)) {
    const target: AnyRoute = route;
    commands[name] = (input) => desk.call(target, input);
  }
  return Object.freeze(commands) as unknown as DeskCommands;
};
