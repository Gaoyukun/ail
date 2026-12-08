import { readdirSync, statSync } from "node:fs";
import { join, resolve } from "node:path";

const skipped: readonly string[] = Object.freeze(["node_modules", "dist", ".git"]);

export const walkFiles = (paths: readonly string[], accept: (file: string) => boolean): string[] => {
  const found: string[] = [];
  const visit = (path: string): void => {
    const stat = statSync(path, { throwIfNoEntry: false });
    if (stat === undefined) {
      throw new Error(`${path} does not exist`);
    }
    if (stat.isFile()) {
      if (accept(path)) {
        found.push(path);
      }
      return;
    }
    for (const entry of readdirSync(path, { withFileTypes: true })) {
      if (!(entry.isDirectory() && skipped.includes(entry.name))) {
        visit(join(path, entry.name));
      }
    }
  };
  for (const path of paths) {
    visit(resolve(path));
  }
  return found.sort();
};
