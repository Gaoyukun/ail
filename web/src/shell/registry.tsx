import { createContext, use } from "react";
import type { Registry } from "../ui/contributions.ts";

export const RegistryContext = createContext<Registry | null>(null);

export const useRegistry = (): Registry => {
  const registry = use(RegistryContext);
  if (registry === null) {
    throw new Error("the shell registry is used outside <Shell>");
  }
  return registry;
};
