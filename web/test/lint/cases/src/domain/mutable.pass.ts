import { z } from "zod";

const Item = z.strictObject({ id: z.string() });

export const Named = Item.extend({ name: z.string() });

export const LIMITS = Object.freeze({ max: 3, kinds: ["a", "b"] });

export const KINDS = ["a", "b"] as const;

const word = /^[a-z]+$/i;

export const isWord = (text: string): boolean => word.test(text);

const items = Object.freeze(["x"]);

export const fill = (): string[] => {
  const items: string[] = [];
  items.push("y");
  return items;
};

export const first = (): string => items[0] ?? "";

export const collect = (keys: readonly string[]): Map<string, number> => {
  const seen = new Map<string, number>();
  for (const key of keys) {
    seen.set(key, key.length);
  }
  return seen;
};
