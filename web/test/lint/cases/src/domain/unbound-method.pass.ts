interface Store {
  readonly getState: () => number;
  readonly subscribe: (listener: () => void) => () => void;
}

export const parts = (store: Store): readonly [Store["getState"], Store["subscribe"]] => {
  const { getState, subscribe } = store;
  return [getState, subscribe];
};
