import type {
  DocumentPort,
  HashPort,
  HttpRequest,
  KeyInput,
  LogFields,
  LogLevel,
  Platform,
  SocketEvents,
  SocketFrame,
  SocketPort,
  StylesheetHandle,
  TimersPort,
} from "../domain/ports.ts";

const socketUrl = (path: string): string =>
  `${window.location.protocol === "https:" ? "wss:" : "ws:"}//${window.location.host}${path}`;

const frameOf = (path: string, data: unknown): SocketFrame => {
  if (typeof data === "string") {
    return data;
  }
  if (data instanceof ArrayBuffer) {
    return new Uint8Array(data);
  }
  throw new TypeError(`${path} delivered a ${Object.prototype.toString.call(data)} message; binaryType is arraybuffer`);
};

const openSocket = (path: string, events: SocketEvents): SocketPort => {
  const socket = new WebSocket(socketUrl(path));
  socket.binaryType = "arraybuffer";
  socket.addEventListener("open", () => events.open());
  socket.addEventListener("message", (event: MessageEvent<unknown>) => {
    events.message(frameOf(path, event.data));
  });
  socket.addEventListener("close", (event) => events.close(event.code, event.reason));
  return Object.freeze({ send: (frame: SocketFrame) => socket.send(frame), close: () => socket.close() });
};

const hash: HashPort = Object.freeze({
  read: () => window.location.hash,
  subscribe: (listener: () => void) => {
    window.addEventListener("hashchange", listener);
    return () => window.removeEventListener("hashchange", listener);
  },
  write: (next: string) => {
    const url = next === "" ? `${window.location.pathname}${window.location.search}` : next;
    window.history.replaceState(window.history.state, "", url);
  },
});

const timers: TimersPort = Object.freeze({
  now: () => Date.now(),
  setTimeout: (callback: () => void, ms: number) => window.setTimeout(callback, ms),
  clearTimeout: (handle: number) => window.clearTimeout(handle),
  setInterval: (callback: () => void, ms: number) => window.setInterval(callback, ms),
  clearInterval: (handle: number) => window.clearInterval(handle),
  frame: (callback: () => void) => {
    const handle = window.requestAnimationFrame(() => callback());
    return () => window.cancelAnimationFrame(handle);
  },
});

const stylesheets = (): Pick<DocumentPort, "insertStylesheet"> => {
  const links = new WeakMap<StylesheetHandle, HTMLLinkElement>();
  return {
    insertStylesheet: (href: string, attributes: Readonly<Record<string, string>>, before: StylesheetHandle | null) => {
      const anchor = before === null ? null : links.get(before);
      if (anchor === undefined) {
        throw new Error(`cannot insert ${href} before a stylesheet that is no longer on the page`);
      }
      const link = document.createElement("link");
      link.rel = "stylesheet";
      link.href = href;
      for (const [name, value] of Object.entries(attributes)) {
        link.setAttribute(name, value);
      }
      document.head.insertBefore(link, anchor);
      const handle: StylesheetHandle = Object.freeze({
        remove: () => {
          links.delete(handle);
          link.remove();
        },
      });
      links.set(handle, link);
      return handle;
    },
  };
};

const windowIcon = (): Pick<DocumentPort, "setIcon"> => {
  const link = document.querySelector<HTMLLinkElement>('link[rel="icon"]');
  if (link === null) {
    throw new Error('index.html has no <link rel="icon"> for the window icon');
  }
  const initial = { href: link.getAttribute("href") ?? "", type: link.getAttribute("type") ?? "" };
  return {
    setIcon: (href: string | null) => {
      link.setAttribute("href", href ?? initial.href);
      link.setAttribute("type", href === null ? initial.type : href.endsWith(".svg") ? "image/svg+xml" : "image/png");
    },
  };
};

const createPage = (): DocumentPort => ({
  ...stylesheets(),
  ...windowIcon(),
  hasSelection: () => {
    const selection = window.getSelection();
    return selection !== null && !selection.isCollapsed && selection.toString() !== "";
  },
  root: () => {
    const element = document.getElementById("root");
    if (element === null) {
      throw new Error("index.html has no #root element to mount the shell on");
    }
    return element;
  },
  meta: (name: string) => document.querySelector(`meta[name="${CSS.escape(name)}"]`)?.getAttribute("content") ?? null,
  setLang: (lang: string) => {
    document.documentElement.lang = lang;
  },
  setTitle: (title: string) => {
    document.title = title;
  },
  setAttribute: (name: string, value: string | null) => {
    if (value === null) {
      document.documentElement.removeAttribute(name);
    } else {
      document.documentElement.setAttribute(name, value);
    }
  },
  onKeyDown: (listener: (input: KeyInput) => void) => {
    const handler = (event: KeyboardEvent): void =>
      listener({
        key: event.key,
        code: event.code,
        altKey: event.altKey,
        ctrlKey: event.ctrlKey,
        metaKey: event.metaKey,
        shiftKey: event.shiftKey,
        defaultPrevented: event.defaultPrevented,
        preventDefault: () => event.preventDefault(),
      });
    document.addEventListener("keydown", handler);
    return () => document.removeEventListener("keydown", handler);
  },
});

const importModule = async (url: string): Promise<unknown> => {
  const loaded: unknown = await import(/* @vite-ignore */ url);
  return loaded;
};

export const createBrowserPlatform = (): Platform =>
  Object.freeze({
    http: async ({ method, path, body, signal }: HttpRequest) => {
      const response = await fetch(path, {
        method,
        body,
        signal,
        credentials: "same-origin",
        headers: typeof body === "string" ? { "content-type": "application/json" } : {},
      });
      return { status: response.status, text: await response.text() };
    },
    socket: openSocket,
    storage: Object.freeze({
      get: (key: string) => window.localStorage.getItem(key),
      set: (key: string, value: string) => window.localStorage.setItem(key, value),
      remove: (key: string) => window.localStorage.removeItem(key),
    }),
    hash,
    search: () => window.location.search,
    reload: () => window.location.reload(),
    origin: () => window.location.origin,
    media: (query: string) => {
      const list = window.matchMedia(query);
      return Object.freeze({
        matches: () => list.matches,
        subscribe: (listener: () => void) => {
          list.addEventListener("change", listener);
          return () => list.removeEventListener("change", listener);
        },
      });
    },
    timers,
    document: Object.freeze(createPage()),
    importModule,
    openWindow: (url: string) => {
      window.open(url, "_blank", "noopener");
    },
    copy: (text: string) => navigator.clipboard.writeText(text),
    log: (level: LogLevel, event: string, fields: LogFields) => {
      console[level](event, fields);
    },
  });
