import { register } from "tsx/esm/api";

register();
const { runCssCommentCheck } = await import("./css-comments.ts");

process.exitCode = runCssCommentCheck(process.argv.slice(2));
