import { noComments } from "./no-comments.ts";
import { noDirectIo } from "./no-direct-io.ts";
import { noModuleMutableState } from "./no-module-mutable-state.ts";
import { noReactEffect } from "./no-react-effect.ts";

interface CompatiblePlugin {
  readonly meta: { readonly name: string; readonly version: string };
}

const plugin = Object.freeze({
  meta: { name: "eslint-plugin-ail", version: "1.0.0" },
  rules: {
    "no-react-effect": noReactEffect,
    "no-comments": noComments,
    "no-direct-io": noDirectIo,
    "no-module-mutable-state": noModuleMutableState,
  },
});

export const ail: CompatiblePlugin = plugin;
