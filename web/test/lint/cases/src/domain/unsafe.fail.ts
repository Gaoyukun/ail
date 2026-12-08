export const field = (text: string): string => {
  const data = JSON.parse(text);
  return data.name;
};

export const call = (text: string): void => {
  JSON.parse(text)();
};

const takes = (value: string): number => value.length;

export const pass = (text: string): number => takes(JSON.parse(text));
