import { register } from "tsx/esm/api";

register();
const { runPurityCheck } = await import("./purity.ts");

process.exitCode = runPurityCheck(process.argv.slice(2));
