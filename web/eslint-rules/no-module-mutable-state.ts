import { AST_NODE_TYPES, ESLintUtils } from "@typescript-eslint/utils";
import type { TSESLint, TSESTree } from "@typescript-eslint/utils";

const defineRule = ESLintUtils.RuleCreator.withoutDocs;

type MessageId = "binding" | "construct" | "literal" | "regex" | "call" | "mutation";

type Context = Readonly<TSESLint.RuleContext<MessageId, []>>;

const mutators: readonly string[] = Object.freeze([
  "push",
  "pop",
  "shift",
  "unshift",
  "splice",
  "sort",
  "reverse",
  "fill",
  "copyWithin",
  "set",
  "add",
  "delete",
  "clear",
]);

const declarator = /^define[A-Z]/;

const chainRoot = (call: TSESTree.CallExpression): string | null => {
  let current: TSESTree.Node = call.callee;
  for (;;) {
    if (current.type === AST_NODE_TYPES.Identifier) {
      return current.name;
    }
    if (current.type === AST_NODE_TYPES.MemberExpression) {
      current = current.object;
    } else if (current.type === AST_NODE_TYPES.CallExpression) {
      current = current.callee;
    } else {
      return null;
    }
  }
};

const calleeProperty = (call: TSESTree.CallExpression): string | null =>
  call.callee.type === AST_NODE_TYPES.MemberExpression &&
  !call.callee.computed &&
  call.callee.property.type === AST_NODE_TYPES.Identifier
    ? call.callee.property.name
    : null;

const isFreeze = (call: TSESTree.CallExpression): boolean =>
  call.callee.type === AST_NODE_TYPES.MemberExpression &&
  call.callee.object.type === AST_NODE_TYPES.Identifier &&
  call.callee.object.name === "Object" &&
  calleeProperty(call) === "freeze";

const unwrap = (node: TSESTree.Expression): TSESTree.Expression =>
  node.type === AST_NODE_TYPES.TSAsExpression ||
  node.type === AST_NODE_TYPES.TSSatisfiesExpression ||
  node.type === AST_NODE_TYPES.TSNonNullExpression
    ? unwrap(node.expression)
    : node;

const isSchemaChain = (node: TSESTree.Expression, schemas: ReadonlySet<string>): boolean => {
  const inner = unwrap(node);
  if (inner.type !== AST_NODE_TYPES.CallExpression) {
    return false;
  }
  const root = chainRoot(inner);
  return root !== null && (root === "z" || schemas.has(root));
};

const allowedCall = (call: TSESTree.CallExpression, schemas: ReadonlySet<string>): boolean => {
  if (call.callee.type === AST_NODE_TYPES.Identifier) {
    const name = call.callee.name;
    return name === "createContext" || name === "lazy" || declarator.test(name);
  }
  const property = calleeProperty(call);
  if (property === "createContext" || property === "lazy") {
    return true;
  }
  return isSchemaChain(call, schemas);
};

const isNode = (value: unknown): value is TSESTree.Node =>
  value !== null && typeof value === "object" && "type" in value && typeof value.type === "string";

const children = (node: TSESTree.Node): TSESTree.Node[] =>
  Object.entries(node).flatMap(([key, value]: [string, unknown]) => {
    if (key === "parent") {
      return [];
    }
    const items: unknown[] = Array.isArray(value) ? value : [value];
    return items.filter(isNode);
  });

const isConstAssertion = (node: TSESTree.TSAsExpression): boolean =>
  node.typeAnnotation.type === AST_NODE_TYPES.TSTypeReference &&
  node.typeAnnotation.typeName.type === AST_NODE_TYPES.Identifier &&
  node.typeAnnotation.typeName.name === "const";

const inspectInit = (context: Context, node: TSESTree.Node, frozen: boolean, schemas: ReadonlySet<string>): void => {
  switch (node.type) {
    case AST_NODE_TYPES.ArrowFunctionExpression:
    case AST_NODE_TYPES.FunctionExpression:
    case AST_NODE_TYPES.ClassExpression:
      return;
    case AST_NODE_TYPES.NewExpression:
      context.report({ node, messageId: "construct" });
      return;
    case AST_NODE_TYPES.Literal:
      if ("regex" in node && /[gy]/.test(node.regex.flags)) {
        context.report({ node, messageId: "regex" });
      }
      return;
    case AST_NODE_TYPES.TSAsExpression:
      inspectInit(context, node.expression, frozen || isConstAssertion(node), schemas);
      return;
    case AST_NODE_TYPES.ObjectExpression:
    case AST_NODE_TYPES.ArrayExpression:
      if (!frozen) {
        context.report({ node, messageId: "literal" });
      }
      for (const child of children(node)) {
        inspectInit(context, child, true, schemas);
      }
      return;
    case AST_NODE_TYPES.CallExpression:
      if (isFreeze(node) || allowedCall(node, schemas)) {
        for (const child of children(node)) {
          inspectInit(context, child, true, schemas);
        }
        return;
      }
      context.report({ node, messageId: "call" });
      return;
    default:
      for (const child of children(node)) {
        inspectInit(context, child, frozen, schemas);
      }
  }
};

const rootIdentifier = (node: TSESTree.Node): TSESTree.Identifier | null => {
  let current = node;
  while (current.type === AST_NODE_TYPES.MemberExpression) {
    current = current.object;
  }
  return current.type === AST_NODE_TYPES.Identifier ? current : null;
};

const isTopLevelConst = (context: Context, identifier: TSESTree.Identifier): boolean => {
  let scope: TSESLint.Scope.Scope | null = context.sourceCode.getScope(identifier);
  while (scope !== null) {
    const variable = scope.set.get(identifier.name);
    if (variable !== undefined) {
      const declared = variable.defs[0]?.node;
      return (
        scope.block.type === AST_NODE_TYPES.Program &&
        declared?.type === AST_NODE_TYPES.VariableDeclarator &&
        declared.parent.kind === "const"
      );
    }
    scope = scope.upper;
  }
  return false;
};

const checkMutation = (context: Context, target: TSESTree.Node, report: TSESTree.Node): void => {
  if (target.type !== AST_NODE_TYPES.MemberExpression) {
    return;
  }
  const root = rootIdentifier(target);
  if (root !== null && isTopLevelConst(context, root)) {
    context.report({ node: report, messageId: "mutation", data: { name: root.name } });
  }
};

const declarations = (program: TSESTree.Program): TSESTree.VariableDeclaration[] =>
  program.body.flatMap((statement) => {
    if (statement.type === AST_NODE_TYPES.VariableDeclaration) {
      return [statement];
    }
    if (
      statement.type === AST_NODE_TYPES.ExportNamedDeclaration &&
      statement.declaration?.type === AST_NODE_TYPES.VariableDeclaration
    ) {
      return [statement.declaration];
    }
    return [];
  });

export const noModuleMutableState = defineRule({
  meta: {
    type: "problem",
    messages: {
      binding: "Module-level {{kind}} is not allowed (zero module-level mutable state)",
      construct: "Module-level `new` is not allowed: create instances inside a factory",
      literal: "Module-level object and array literals must be frozen with `as const` or Object.freeze",
      regex: "Module-level regular expressions must not carry the g or y flag",
      call: "Module-level calls are limited to Zod schema chains, createContext, Object.freeze, lazy and define* declarations",
      mutation: "The module-level constant {{name}} must not be mutated",
    },
    schema: [],
  },
  defaultOptions: [],
  create: (context) => ({
    Program: (program) => {
      const schemas = new Set<string>();
      for (const declaration of declarations(program)) {
        if (declaration.kind !== "const") {
          context.report({ node: declaration, messageId: "binding", data: { kind: declaration.kind } });
          continue;
        }
        for (const item of declaration.declarations) {
          if (item.init === null) {
            continue;
          }
          inspectInit(context, item.init, false, schemas);
          if (item.id.type === AST_NODE_TYPES.Identifier && isSchemaChain(item.init, schemas)) {
            schemas.add(item.id.name);
          }
        }
      }
    },
    CallExpression: (node) => {
      const property = calleeProperty(node);
      if (property !== null && mutators.includes(property) && node.callee.type === AST_NODE_TYPES.MemberExpression) {
        const root = rootIdentifier(node.callee.object);
        if (root !== null && isTopLevelConst(context, root)) {
          context.report({ node, messageId: "mutation", data: { name: root.name } });
        }
      }
    },
    AssignmentExpression: (node) => checkMutation(context, node.left, node),
    UpdateExpression: (node) => checkMutation(context, node.argument, node),
    UnaryExpression: (node) => {
      if (node.operator === "delete") {
        checkMutation(context, node.argument, node);
      }
    },
  }),
});
