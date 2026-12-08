import { warnPage } from "./page.ts";
import type { PageWindow } from "./page.ts";
import { SKIN_WORDS } from "./words.ts";
import type { Language } from "./words.ts";

export type Style =
  | { readonly kind: "none" }
  | { readonly kind: "sheet"; readonly path: string }
  | { readonly kind: "refused"; readonly reason: string };

const BUILD_STYLESHEET = /^\/plugins\/[^/]+\/[0-9a-f]{12}\/.+\.css$/;
const SHARE_PAGE = /^\/s\//;

export const languageOf = (href: string): Language => (new URL(href).searchParams.get("lang") === "en" ? "en" : "zh");

export const styleOf = (href: string): Style => {
  const page = new URL(href);
  const style = page.searchParams.get("style");
  if (style === null || SHARE_PAGE.test(page.pathname)) {
    return { kind: "none" };
  }
  let url: URL;
  try {
    url = new URL(style, page);
  } catch {
    return { kind: "refused", reason: `style=${style} is not an address` };
  }
  if (url.origin !== page.origin) {
    return { kind: "refused", reason: `style=${style} is not on the page's origin ${page.origin}` };
  }
  if (!BUILD_STYLESHEET.test(url.pathname)) {
    return { kind: "refused", reason: `style=${style} is not a .css file of a UI plugin build (/plugins/<id>/<build>/<path>.css)` };
  }
  return { kind: "sheet", path: url.pathname };
};

export const applySkin = (win: PageWindow, icon: string): Language => {
  const doc = win.document;
  const href = win.location.href;
  const lang = languageOf(href);
  const style = styleOf(href);
  if (style.kind === "sheet") {
    const link = doc.createElement("link");
    link.rel = "stylesheet";
    link.href = style.path;
    doc.head.append(link);
  } else if (style.kind === "refused") {
    warnPage(doc, SKIN_WORDS[lang].refused(style.reason));
  }
  const favicon = doc.createElement("link");
  favicon.rel = "icon";
  favicon.type = "image/svg+xml";
  favicon.href = icon;
  doc.head.append(favicon);
  return lang;
};
