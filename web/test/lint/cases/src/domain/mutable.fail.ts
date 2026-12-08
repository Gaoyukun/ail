export let counter = 0;

const cache = new Map<string, string>();

export const sizes = [1, 2, 3];

export const everywhere = /x/g;

export const startedAt = Date.now();

const frozen = Object.freeze({ items: [] as string[] });

export const remember = (key: string): void => {
  cache.set(key, key);
  frozen.items.push(key);
};
