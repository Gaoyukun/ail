export const load = (): Promise<Response> => fetch("/api/goals");

export const remember = (key: string): string | null => window.localStorage.getItem(key);

export const later = (run: () => void): number => globalThis.setTimeout(run, 10);
