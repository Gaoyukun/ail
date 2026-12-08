export type PageWindow = Window & typeof globalThis;

export interface KitStorage {
  readonly get: (key: string) => string | null;
  readonly set: (key: string, value: string) => void;
  readonly remove: (key: string) => void;
}

export interface KitEnv {
  readonly window: PageWindow;
  readonly storage: KitStorage;
  readonly icon: string;
}

export const messageOf = (error: unknown): string => (error instanceof Error ? error.message : String(error));

export const whenParsed = (doc: Document, run: () => void): void => {
  if (doc.readyState === "loading") {
    doc.addEventListener("DOMContentLoaded", run, { once: true });
  } else {
    run();
  }
};

export const make = <K extends keyof HTMLElementTagNameMap>(
  doc: Document,
  tag: K,
  className: string,
  text = "",
): HTMLElementTagNameMap[K] => {
  const element = doc.createElement(tag);
  element.className = className;
  element.textContent = text;
  return element;
};

export const alertPage = (doc: Document, message: string): void => {
  whenParsed(doc, () => {
    const box = make(doc, "pre", "kit-error", message);
    box.setAttribute("role", "alert");
    doc.body.prepend(box);
  });
};

export const warnPage = (doc: Document, message: string): void => {
  whenParsed(doc, () => {
    const box = make(doc, "p", "kit-warning", message);
    box.setAttribute("role", "status");
    doc.body.prepend(box);
  });
};

export const browserStorage = (store: () => Storage): KitStorage =>
  Object.freeze({
    get: (key: string) => store().getItem(key),
    set: (key: string, value: string) => store().setItem(key, value),
    remove: (key: string) => store().removeItem(key),
  });

export const scriptIcon = (doc: Document, name: string): string => {
  const script = doc.currentScript;
  if (!(script instanceof HTMLScriptElement) || script.src === "") {
    throw new Error(`aiL kit: load the kit with <script src>, so it can find ${name} next to it`);
  }
  return new URL(name, script.src).href;
};

export const timeOf = (lang: "zh" | "en", at: number): string =>
  new Date(at).toLocaleString(lang === "en" ? "en" : "zh-CN", {
    month: "numeric",
    day: "numeric",
    hour: "2-digit",
    minute: "2-digit",
  });
