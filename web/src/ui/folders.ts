export const directoryNames = (listing: string): readonly string[] =>
  listing
    .split("\n")
    .map((line) => line.replace(/\r$/, ""))
    .filter((line) => line.endsWith("/") && !line.startsWith("("))
    .map((line) => line.slice(0, -1));

export const listingNote = (listing: string): string | null => {
  const last = listing.trimEnd().split("\n").at(-1) ?? "";
  return last.startsWith("(Partial") ? last : null;
};

const separatorOf = (path: string): string => (path.includes("\\") && !path.includes("/") ? "\\" : "/");

export const childPath = (dir: string, name: string): string => {
  const separator = separatorOf(dir);
  return dir.endsWith(separator) ? `${dir}${name}` : `${dir}${separator}${name}`;
};

export const parentPath = (dir: string): string => {
  const separator = separatorOf(dir);
  const trimmed = dir.length > 1 && dir.endsWith(separator) && !/^[A-Za-z]:\\$/.test(dir) ? dir.slice(0, -1) : dir;
  const cut = trimmed.lastIndexOf(separator);
  if (cut < 0) {
    return trimmed;
  }
  const parent = trimmed.slice(0, cut);
  if (parent === "") {
    return separator;
  }
  return /^[A-Za-z]:$/.test(parent) ? `${parent}\\` : parent;
};
