import type { Platform, SocketEvents, SocketFrame, SocketPort } from "../../src/domain/ports.ts";

export interface FakeSocket {
  readonly path: string;
  readonly sent: () => unknown[];
  readonly closedByClient: () => boolean;
  readonly open: () => void;
  readonly receive: (frame: unknown) => void;
  readonly receiveText: (text: string) => void;
  readonly receiveBytes: (bytes: Uint8Array) => void;
  readonly close: (code: number, reason: string) => void;
}

export interface FakeSockets {
  readonly port: Platform["socket"];
  readonly all: () => readonly FakeSocket[];
  readonly last: () => FakeSocket;
}

const describeFrame = (frame: SocketFrame): string => (typeof frame === "string" ? frame : `${frame.byteLength} binary bytes`);

const createPair = (path: string, events: SocketEvents): { readonly socket: FakeSocket; readonly port: SocketPort } => {
  const sent: SocketFrame[] = [];
  let closedByClient = false;
  const socket: FakeSocket = Object.freeze({
    path,
    sent: () => sent.map((frame): unknown => (typeof frame === "string" ? JSON.parse(frame) : frame)),
    closedByClient: () => closedByClient,
    open: () => events.open(),
    receive: (frame: unknown) => events.message(JSON.stringify(frame)),
    receiveText: (text: string) => events.message(text),
    receiveBytes: (bytes: Uint8Array) => events.message(bytes),
    close: (code: number, reason: string) => events.close(code, reason),
  });
  const port: SocketPort = Object.freeze({
    send: (frame: SocketFrame) => {
      if (closedByClient) {
        throw new Error(`sent ${describeFrame(frame)} on a socket the client already closed`);
      }
      sent.push(frame);
    },
    close: () => {
      closedByClient = true;
    },
  });
  return { socket, port };
};

export const createFakeSockets = (): FakeSockets => {
  const sockets: FakeSocket[] = [];
  return Object.freeze({
    port: (path: string, events: SocketEvents) => {
      const pair = createPair(path, events);
      sockets.push(pair.socket);
      return pair.port;
    },
    all: () => [...sockets],
    last: () => {
      const socket = sockets.at(-1);
      if (socket === undefined) {
        throw new Error("no socket has been opened yet");
      }
      return socket;
    },
  });
};
