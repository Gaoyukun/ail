import { QueryClient } from "@tanstack/query-core";
import type { QueryFunctionContext } from "@tanstack/query-core";
import type { AnyRoute, DeskClient, InputOf, OutputOf } from "./desk-client.ts";
import { isPushRoute } from "./invalidation.ts";
import type { DeskQueryKey } from "./invalidation.ts";

export const createQueryClient = (): QueryClient =>
  new QueryClient({
    defaultOptions: {
      queries: {
        staleTime: Infinity,
        refetchOnWindowFocus: false,
        refetchOnReconnect: false,
        refetchInterval: false,
        retry: false,
        networkMode: "always",
      },
      mutations: { retry: false, networkMode: "always" },
    },
  });

export interface DeskQueryOptions<T> {
  readonly queryKey: DeskQueryKey;
  readonly queryFn: (context: QueryFunctionContext) => Promise<T>;
  readonly meta: { readonly push: boolean };
}

export interface SeqPaged {
  readonly items: readonly { readonly seq: number }[];
  readonly has_more: boolean;
}

export interface NewestPaged {
  readonly items: readonly { readonly id: string | number }[];
  readonly has_more: boolean;
}

export interface SincePaged {
  readonly next_since: number | null;
}

export type PageCursor = number | string;

export interface DeskPagesOptions<T, P extends PageCursor = number> {
  readonly queryKey: DeskQueryKey;
  readonly queryFn: (context: QueryFunctionContext<DeskQueryKey, P | null>) => Promise<T>;
  readonly initialPageParam: P | null;
  readonly getNextPageParam: (last: T) => P | null;
  readonly meta: { readonly push: boolean };
}

export interface DeskQueries {
  readonly options: <T extends AnyRoute>(route: T, input: InputOf<T>) => DeskQueryOptions<OutputOf<T>>;
  readonly seqPages: <T extends AnyRoute>(route: T, input: InputOf<T>) => DeskPagesOptions<OutputOf<T>>;
  readonly newestPages: <T extends AnyRoute>(route: T, input: InputOf<T>) => DeskPagesOptions<OutputOf<T>, PageCursor>;
  readonly allPages: <T extends AnyRoute>(route: T, input: InputOf<T>) => DeskQueryOptions<readonly OutputOf<T>[]>;
}

export const olderCursor = (page: SeqPaged): number | null => (page.has_more ? (page.items[0]?.seq ?? null) : null);

export const beforeCursor = (page: NewestPaged): PageCursor | null => (page.has_more ? (page.items.at(-1)?.id ?? null) : null);

export const createDeskQueries = (desk: DeskClient, ready: Promise<void>): DeskQueries => {
  const options = <T extends AnyRoute>(route: T, input: InputOf<T>): DeskQueryOptions<OutputOf<T>> => {
    const push = isPushRoute(route.path);
    return {
      queryKey: [route.path, input.params, input.query],
      queryFn: async ({ signal }) => {
        if (push) {
          await ready;
        }
        return desk.call(route, { ...input, signal });
      },
      meta: { push },
    };
  };
  const seqPages = <T extends AnyRoute>(route: T, input: InputOf<T>): DeskPagesOptions<OutputOf<T>> => {
    const push = isPushRoute(route.path);
    return {
      queryKey: [route.path, input.params, { pages: input.query }],
      queryFn: async ({ signal, pageParam }) => {
        if (push) {
          await ready;
        }
        const cursor = pageParam === null ? { tail: true } : { before_seq: pageParam };
        const query: unknown = { ...(input.query as object), ...cursor };
        return desk.call(route, { ...input, query, signal });
      },
      initialPageParam: null,
      getNextPageParam: (last) => olderCursor(last as SeqPaged),
      meta: { push },
    };
  };
  const newestPages = <T extends AnyRoute>(route: T, input: InputOf<T>): DeskPagesOptions<OutputOf<T>, PageCursor> => {
    const push = isPushRoute(route.path);
    return {
      queryKey: [route.path, input.params, { newest: input.query }],
      queryFn: async ({ signal, pageParam }) => {
        if (push) {
          await ready;
        }
        const query: unknown = pageParam === null ? input.query : { ...(input.query as object), before: pageParam };
        return desk.call(route, { ...input, query, signal });
      },
      initialPageParam: null,
      getNextPageParam: (last) => beforeCursor(last as NewestPaged),
      meta: { push },
    };
  };
  const allPages = <T extends AnyRoute>(route: T, input: InputOf<T>): DeskQueryOptions<readonly OutputOf<T>[]> => {
    const push = isPushRoute(route.path);
    return {
      queryKey: [route.path, input.params, { all: input.query }],
      queryFn: async ({ signal }) => {
        if (push) {
          await ready;
        }
        const pages: OutputOf<T>[] = [];
        let since: number | null = (input.query as { readonly since?: number }).since ?? 0;
        while (since !== null) {
          const query: unknown = { ...(input.query as object), since };
          const page = await desk.call(route, { ...input, query, signal });
          const next = (page as SincePaged).next_since;
          if (next !== null && next <= since) {
            throw new RangeError(`${route.path} answered next_since ${next} for since ${since}; the pages do not advance`);
          }
          pages.push(page);
          since = next;
        }
        return pages;
      },
      meta: { push },
    };
  };
  return Object.freeze({ options, seqPages, newestPages, allPages });
};
