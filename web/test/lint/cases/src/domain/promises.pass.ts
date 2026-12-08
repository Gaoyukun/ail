const save = (value: string): Promise<number> => Promise.resolve(value.length);

export const run = async (): Promise<number> => {
  const size = await save("x");
  void save("y");
  return size;
};
