export type HttpMethod = "GET" | "POST" | "PUT" | "PATCH" | "DELETE";

export interface HttpRequest {
  readonly method: HttpMethod;
  readonly path: string;
  readonly body: string | Blob | null;
  readonly signal: AbortSignal | null;
}

export interface HttpResponse {
  readonly status: number;
  readonly text: string;
}

export type SocketFrame = string | Uint8Array;

export interface SocketEvents {
  readonly open: () => void;
  readonly message: (frame: SocketFrame) => void;
  readonly close: (code: number, reason: string) => void;
}

export interface SocketPort {
  readonly send: (frame: SocketFrame) => void;
  readonly close: () => void;
}

export interface StoragePort {
  readonly get: (key: string) => string | null;
  readonly set: (key: string, value: string) => void;
  readonly remove: (key: string) => void;
}

export interface HashPort {
  readonly read: () => string;
  readonly subscribe: (listener: () => void) => () => void;
  readonly write: (hash: string) => void;
}

export interface MediaPort {
  readonly matches: () => boolean;
  readonly subscribe: (listener: () => void) => () => void;
}

export type TimerHandle = number;

export interface TimersPort {
  readonly now: () => number;
  readonly setTimeout: (callback: () => void, ms: number) => TimerHandle;
  readonly clearTimeout: (handle: TimerHandle) => void;
  readonly setInterval: (callback: () => void, ms: number) => TimerHandle;
  readonly clearInterval: (handle: TimerHandle) => void;
  readonly frame: (callback: () => void) => () => void;
}

export interface KeyInput {
  readonly key: string;
  readonly code: string;
  readonly altKey: boolean;
  readonly ctrlKey: boolean;
  readonly metaKey: boolean;
  readonly shiftKey: boolean;
  readonly defaultPrevented: boolean;
  readonly preventDefault: () => void;
}

export interface StylesheetHandle {
  readonly remove: () => void;
}

export interface DocumentPort {
  readonly root: () => HTMLElement;
  readonly meta: (name: string) => string | null;
  readonly setLang: (lang: string) => void;
  readonly setTitle: (title: string) => void;
  readonly setIcon: (href: string | null) => void;
  readonly hasSelection: () => boolean;
  readonly setAttribute: (name: string, value: string | null) => void;
  readonly onKeyDown: (listener: (input: KeyInput) => void) => () => void;
  readonly insertStylesheet: (
    href: string,
    attributes: Readonly<Record<string, string>>,
    before: StylesheetHandle | null,
  ) => StylesheetHandle;
}

export type LogLevel = "info" | "warn" | "error";

export type LogFields = Readonly<Record<string, unknown>>;

export interface Platform {
  readonly http: (request: HttpRequest) => Promise<HttpResponse>;
  readonly socket: (path: string, events: SocketEvents) => SocketPort;
  readonly storage: StoragePort;
  readonly hash: HashPort;
  readonly search: () => string;
  readonly reload: () => void;
  readonly origin: () => string;
  readonly media: (query: string) => MediaPort;
  readonly timers: TimersPort;
  readonly document: DocumentPort;
  readonly importModule: (url: string) => Promise<unknown>;
  readonly openWindow: (url: string) => void;
  readonly copy: (text: string) => Promise<void>;
  readonly log: (level: LogLevel, event: string, fields: LogFields) => void;
}
