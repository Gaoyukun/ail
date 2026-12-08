import { AST_NODE_TYPES, ESLintUtils } from "@typescript-eslint/utils";
import type { TSESTree } from "@typescript-eslint/utils";

const defineRule = ESLintUtils.RuleCreator.withoutDocs;

const forbidden: readonly string[] = Object.freeze([
  "fetch",
  "XMLHttpRequest",
  "WebSocket",
  "EventSource",
  "localStorage",
  "sessionStorage",
  "indexedDB",
  "location",
  "history",
  "confirm",
  "alert",
  "prompt",
  "open",
  "navigator",
  "document",
  "setTimeout",
  "setInterval",
  "requestAnimationFrame",
]);

const hosts: readonly string[] = Object.freeze(["window", "globalThis", "self"]);

const propertyName = (node: TSESTree.MemberExpression): string | null => {
  if (!node.computed && node.property.type === AST_NODE_TYPES.Identifier) {
    return node.property.name;
  }
  if (node.computed && node.property.type === AST_NODE_TYPES.Literal && typeof node.property.value === "string") {
    return node.property.value;
  }
  return null;
};

export const noDirectIo = defineRule({
  meta: {
    type: "problem",
    messages: {
      global: "Direct I/O through the global {{name}} is not allowed: go through the Platform port",
      member: "Direct I/O through {{host}}.{{name}} is not allowed: go through the Platform port",
    },
    schema: [],
  },
  defaultOptions: [],
  create: (context) => ({
    MemberExpression: (node) => {
      const name = propertyName(node);
      if (
        node.object.type === AST_NODE_TYPES.Identifier &&
        hosts.includes(node.object.name) &&
        name !== null &&
        forbidden.includes(name)
      ) {
        context.report({ node, messageId: "member", data: { host: node.object.name, name } });
      }
    },
    "Program:exit": (node) => {
      const scope = context.sourceCode.getScope(node);
      const references = [
        ...scope.through,
        ...scope.variables.filter((variable) => variable.defs.length === 0).flatMap((variable) => variable.references),
      ];
      for (const reference of references) {
        const name = reference.identifier.name;
        if (forbidden.includes(name)) {
          context.report({ node: reference.identifier, messageId: "global", data: { name } });
        }
      }
    },
  }),
});
