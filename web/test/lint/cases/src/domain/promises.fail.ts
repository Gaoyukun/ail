const save = (value: string): Promise<number> => Promise.resolve(value.length);

export const run = (): void => {
  save("x");
};
