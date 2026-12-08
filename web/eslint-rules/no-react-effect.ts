import { AST_NODE_TYPES, ESLintUtils } from "@typescript-eslint/utils";
import type { TSESLint, TSESTree } from "@typescript-eslint/utils";

const defineRule = ESLintUtils.RuleCreator.withoutDocs;

const effects: readonly string[] = Object.freeze(["useEffect", "useLayoutEffect", "useInsertionEffect"]);

const nameOf = (node: TSESTree.Node): string | null => {
  if (node.type === AST_NODE_TYPES.Identifier) {
    return node.name;
  }
  if (node.type === AST_NODE_TYPES.Literal && typeof node.value === "string") {
    return node.value;
  }
  return null;
};

type Context = Readonly<TSESLint.RuleContext<"effect", []>>;

const check = (context: Context, node: TSESTree.Node, name: string | null): void => {
  if (name !== null && effects.includes(name)) {
    context.report({ node, messageId: "effect", data: { name } });
  }
};

export const noReactEffect = defineRule({
  meta: {
    type: "problem",
    messages: {
      effect:
        "{{name}} is not allowed (zero-effect gate): use pure computation, event handlers, key resets, useSyncExternalStore or ref cleanup callbacks",
    },
    schema: [],
  },
  defaultOptions: [],
  create: (context) => ({
    ImportSpecifier: (node) => check(context, node, nameOf(node.imported)),
    ExportSpecifier: (node) => check(context, node, nameOf(node.local)),
    MemberExpression: (node) => check(context, node, nameOf(node.property)),
    "ObjectPattern > Property": (node: TSESTree.Property) => check(context, node, nameOf(node.key)),
    CallExpression: (node) =>
      check(context, node, node.callee.type === AST_NODE_TYPES.Identifier ? node.callee.name : null),
  }),
});
