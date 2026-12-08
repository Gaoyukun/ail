class Counter {
  count = 0;

  increment(): number {
    this.count += 1;
    return this.count;
  }
}

export const detach = (counter: Counter): (() => number) => {
  const { increment } = counter;
  return increment;
};
