interface Clock {
  readonly setTimeout: (run: () => void, ms: number) => number;
}

export const later = (clock: Clock, run: () => void): number => clock.setTimeout(run, 10);

export const title = (document: { readonly title: string }): string => document.title;

export const settings = Object.freeze({ location: "left", history: 3 });
