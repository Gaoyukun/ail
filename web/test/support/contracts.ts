import { readFileSync } from "node:fs";
import { join } from "node:path";
import { parse } from "yaml";
import type { z } from "zod";

export const readContract = <T extends z.ZodType>(relative: string, schema: T): z.output<T> => {
  const raw: unknown = parse(readFileSync(join(import.meta.dirname, "../../../spec/contracts", relative), "utf8"));
  return schema.parse(raw);
};
