export const here = (): string => window.location.href;

export const load = async (url: string): Promise<unknown> => {
  const loaded: unknown = await import(/* @vite-ignore */ url);
  return loaded;
};
