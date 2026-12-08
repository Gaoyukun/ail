import { register } from "tsx/esm/api";

register();
const { createConfig } = await import("./eslint-rules/config.ts");

export default createConfig("");
