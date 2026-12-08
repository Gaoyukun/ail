import { setImmediate as nextTurn, setTimeout as delay } from "node:timers/promises";
import type {
  DocumentPort,
  HashPort,
  KeyInput,
  LogFields,
  LogLevel,
  MediaPort,
  Platform,
  StoragePort,
  StylesheetHandle,
} from "../../src/domain/ports.ts";
import { createManualClock } from "./clock.ts";
import type { ManualClock } from "./clock.ts";
import { createFakeHttp } from "./http.ts";
import type { FakeHttp } from "./http.ts";
import { createFakeSockets } from "./socket.ts";
import type { FakeSockets } from "./socket.ts";

export interface LogEntry {
  readonly level: LogLevel;
  readonly event: string;
  readonly fields: LogFields;
}

export interface FakeStorage extends StoragePort {
  readonly entries: () => Readonly<Record<string, string>>;
}

export interface FakeHash extends HashPort {
  readonly visit: (hash: string) => void;
  readonly writes: () => readonly string[];
}

export interface FakeStylesheet {
  readonly href: string;
  readonly attributes: Readonly<Record<string, string>>;
}

export interface FakeDocument extends DocumentPort {
  readonly title: () => string;
  readonly icon: () => string | null;
  readonly select: (selected: boolean) => void;
  readonly lang: () => string;
  readonly attributes: () => Readonly<Record<string, string>>;
  readonly press: (input: KeyInput) => void;
  readonly stylesheets: () => readonly FakeStylesheet[];
  readonly sheetOps: () => readonly string[];
}

export interface FakeModules {
  readonly define: (url: string, load: () => unknown) => void;
  readonly imports: () => readonly string[];
}

export interface FakeMedia {
  readonly port: (query: string) => MediaPort;
  readonly set: (query: string, matches: boolean) => void;
}

export interface FakePlatform {
  readonly platform: Platform;
  readonly http: FakeHttp;
  readonly sockets: FakeSockets;
  readonly clock: ManualClock;
  readonly storage: FakeStorage;
  readonly hash: FakeHash;
  readonly document: FakeDocument;
  readonly media: FakeMedia;
  readonly modules: FakeModules;
  readonly logs: () => readonly LogEntry[];
  readonly opened: () => readonly string[];
  readonly copied: () => readonly string[];
  readonly reloads: () => number;
}

const createFakeModules = (): FakeModules & { readonly importModule: (url: string) => Promise<unknown> } => {
  const loaders = new Map<string, () => unknown>();
  const imported: string[] = [];
  return Object.freeze({
    define: (url: string, load: () => unknown) => {
      loaders.set(url, load);
    },
    imports: () => [...imported],
    importModule: (url: string) => {
      imported.push(url);
      const load = loaders.get(url);
      return load === undefined
        ? Promise.reject(new TypeError(`Failed to fetch dynamically imported module: ${url}`))
        : Promise.resolve().then(load);
    },
  });
};

export const createFakeStorage = (initial: Readonly<Record<string, string>>): FakeStorage => {
  const values = new Map(Object.entries(initial));
  return Object.freeze({
    get: (key: string) => values.get(key) ?? null,
    set: (key: string, value: string) => {
      values.set(key, value);
    },
    remove: (key: string) => {
      values.delete(key);
    },
    entries: () => Object.fromEntries(values),
  });
};

export const createFakeHash = (initial: string): FakeHash => {
  let current = initial;
  const listeners = new Set<() => void>();
  const written: string[] = [];
  return Object.freeze({
    read: () => current,
    subscribe: (listener: () => void) => {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
    write: (next: string) => {
      current = next;
      written.push(next);
    },
    writes: () => [...written],
    visit: (next: string) => {
      current = next;
      for (const listener of [...listeners]) {
        listener();
      }
    },
  });
};

export const createFakeDocument = (meta: Readonly<Record<string, string>>): FakeDocument => {
  let title = "";
  let icon: string | null = null;
  let selected = false;
  let lang = "";
  const attributes = new Map<string, string>();
  const keyListeners = new Set<(input: KeyInput) => void>();
  const sheets: { readonly handle: StylesheetHandle; readonly sheet: FakeStylesheet }[] = [];
  const ops: string[] = [];
  const indexOf = (handle: StylesheetHandle): number => {
    const index = sheets.findIndex((entry) => entry.handle === handle);
    if (index < 0) {
      throw new Error("the stylesheet handle is not in the fake head");
    }
    return index;
  };
  return Object.freeze({
    insertStylesheet: (href: string, given: Readonly<Record<string, string>>, before: StylesheetHandle | null) => {
      const sheet = Object.freeze({ href, attributes: Object.freeze({ ...given }) });
      const handle: StylesheetHandle = Object.freeze({
        remove: () => {
          sheets.splice(indexOf(handle), 1);
          ops.push(`- ${href}`);
        },
      });
      sheets.splice(before === null ? sheets.length : indexOf(before), 0, { handle, sheet });
      ops.push(`+ ${href}`);
      return handle;
    },
    stylesheets: () => sheets.map((entry) => entry.sheet),
    sheetOps: () => [...ops],
    root: () => {
      throw new Error("the fake document has no DOM to mount on");
    },
    meta: (name: string) => meta[name] ?? null,
    setLang: (next: string) => {
      lang = next;
    },
    setTitle: (next: string) => {
      title = next;
    },
    setIcon: (next: string | null) => {
      icon = next;
    },
    hasSelection: () => selected,
    select: (next: boolean) => {
      selected = next;
    },
    icon: () => icon,
    setAttribute: (name: string, value: string | null) => {
      if (value === null) {
        attributes.delete(name);
      } else {
        attributes.set(name, value);
      }
    },
    onKeyDown: (listener: (input: KeyInput) => void) => {
      keyListeners.add(listener);
      return () => {
        keyListeners.delete(listener);
      };
    },
    title: () => title,
    lang: () => lang,
    attributes: () => Object.fromEntries(attributes),
    press: (input: KeyInput) => {
      for (const listener of [...keyListeners]) {
        listener(input);
      }
    },
  });
};

const createFakeMedia = (): FakeMedia => {
  const matches = new Map<string, boolean>();
  const listeners = new Map<string, Set<() => void>>();
  const listenersOf = (query: string): Set<() => void> => {
    const known = listeners.get(query);
    if (known !== undefined) {
      return known;
    }
    const created = new Set<() => void>();
    listeners.set(query, created);
    return created;
  };
  return Object.freeze({
    port: (query: string) =>
      Object.freeze({
        matches: () => matches.get(query) ?? false,
        subscribe: (listener: () => void) => {
          listenersOf(query).add(listener);
          return () => {
            listenersOf(query).delete(listener);
          };
        },
      }),
    set: (query: string, next: boolean) => {
      matches.set(query, next);
      for (const listener of [...listenersOf(query)]) {
        listener();
      }
    },
  });
};

export interface FakePlatformOptions {
  readonly storage?: Readonly<Record<string, string>>;
  readonly hash?: string;
  readonly search?: string;
  readonly meta?: Readonly<Record<string, string>>;
}

export const createFakePlatform = (options: FakePlatformOptions = {}): FakePlatform => {
  const http = createFakeHttp();
  const sockets = createFakeSockets();
  const clock = createManualClock(1_000_000);
  const storage = createFakeStorage(options.storage ?? {});
  const hash = createFakeHash(options.hash ?? "");
  const document = createFakeDocument(options.meta ?? {});
  const media = createFakeMedia();
  const modules = createFakeModules();
  const logs: LogEntry[] = [];
  const opened: string[] = [];
  const copied: string[] = [];
  const reloads: number[] = [];
  const platform: Platform = Object.freeze({
    http: http.port,
    socket: sockets.port,
    storage,
    hash,
    search: () => options.search ?? "",
    reload: () => {
      reloads.push(clock.now());
    },
    origin: () => "http://127.0.0.1:4173",
    media: media.port,
    timers: clock,
    document,
    importModule: modules.importModule,
    openWindow: (url: string) => {
      opened.push(url);
    },
    copy: (text: string) => {
      copied.push(text);
      return Promise.resolve();
    },
    log: (level: LogLevel, event: string, fields: LogFields) => {
      logs.push({ level, event, fields });
    },
  });
  return Object.freeze({
    platform,
    http,
    sockets,
    clock,
    storage,
    hash,
    document,
    media,
    modules: Object.freeze({ define: modules.define, imports: modules.imports }),
    logs: () => [...logs],
    opened: () => [...opened],
    copied: () => [...copied],
    reloads: () => reloads.length,
  });
};

const turns = async (count: number): Promise<void> => {
  for (let turn = 0; turn < count; turn += 1) {
    await nextTurn();
  }
};

export const settle = async (): Promise<void> => {
  await turns(10);
  await delay(1);
  await turns(10);
};

export const eventsOf = (logs: readonly LogEntry[], event: string): LogEntry[] => logs.filter((entry) => entry.event === event);
