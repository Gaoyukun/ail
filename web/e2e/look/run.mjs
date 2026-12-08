import { register } from "tsx/esm/api";

register();
const { look } = await import("./main.ts");

process.exitCode = await look(process.argv.slice(2));
