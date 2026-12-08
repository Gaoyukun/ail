import { AST_TOKEN_TYPES, ESLintUtils } from "@typescript-eslint/utils";
import type { TSESTree } from "@typescript-eslint/utils";

const defineRule = ESLintUtils.RuleCreator.withoutDocs;

const reference = /^\/\s*<reference\s+(?:types|lib)="[^"]+"\s*\/>\s*$/;

const allowed = (file: string, comment: TSESTree.Comment): boolean => {
  if (comment.type === AST_TOKEN_TYPES.Line && file.endsWith(".d.ts")) {
    return reference.test(comment.value);
  }
  if (comment.type === AST_TOKEN_TYPES.Block && file.includes("/src/platform/")) {
    return comment.value.trim() === "@vite-ignore";
  }
  return false;
};

const excerpt = (text: string): string => {
  const flat = text.replace(/\s+/g, " ").trim();
  return flat.length > 60 ? `${flat.slice(0, 57)}...` : flat;
};

export const noComments = defineRule({
  meta: {
    type: "problem",
    messages: { comment: "Comments are not allowed (zero-comment gate): {{text}}" },
    schema: [],
  },
  defaultOptions: [],
  create: (context) => ({
    Program: () => {
      const file = context.filename.replaceAll("\\", "/");
      for (const comment of context.sourceCode.getAllComments()) {
        if (!allowed(file, comment)) {
          context.report({ loc: comment.loc, messageId: "comment", data: { text: excerpt(comment.value) } });
        }
      }
    },
  }),
});
