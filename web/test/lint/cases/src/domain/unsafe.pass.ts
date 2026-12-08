import { z } from "zod";

const Named = z.strictObject({ name: z.string() });

export const field = (text: string): string => {
  const data: unknown = JSON.parse(text);
  return Named.parse(data).name;
};
