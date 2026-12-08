const save = (value: string): Promise<number> => Promise.resolve(value.length);

export const run = (values: readonly string[]): void => {
  values.forEach(async (value) => {
    await save(value);
  });
};

export const check = (pending: Promise<number>): string => (pending ? "yes" : "no");
