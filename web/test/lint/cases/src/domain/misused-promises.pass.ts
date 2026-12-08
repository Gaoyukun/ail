const save = (value: string): Promise<number> => Promise.resolve(value.length);

export const run = (values: readonly string[]): void => {
  values.forEach((value) => {
    void save(value);
  });
};
