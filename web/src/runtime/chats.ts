export interface ChatEntry {
  readonly id: string;
  readonly pinned: boolean;
  readonly seen: number;
  readonly shown: boolean;
}

export interface ChatTrim {
  readonly close: readonly string[];
  readonly unpin: readonly string[];
}

const bySeen = (a: ChatEntry, b: ChatEntry): number => a.seen - b.seen;

export const pinLimit = (limit: number): number => Math.max(0, limit - 1);

export const canPin = (chats: readonly ChatEntry[], limit: number): boolean =>
  chats.filter((chat) => chat.pinned).length < pinLimit(limit);

export const trimChats = (chats: readonly ChatEntry[], limit: number, keep: string | null): ChatTrim => {
  const pinned = chats.filter((chat) => chat.pinned).sort(bySeen);
  const unpin = pinned.slice(0, Math.max(0, pinned.length - pinLimit(limit))).map((chat) => chat.id);
  const excess = chats.length - limit;
  if (excess <= 0) {
    return { close: [], unpin };
  }
  const candidates = chats
    .filter((chat) => (!chat.pinned || unpin.includes(chat.id)) && chat.id !== keep)
    .sort((a, b) => (a.shown === b.shown ? bySeen(a, b) : a.shown ? 1 : -1));
  return { close: candidates.slice(0, excess).map((chat) => chat.id), unpin };
};
