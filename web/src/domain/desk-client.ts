import { z } from "zod";
import { ContractError, DeskError, NoRouteError, ReadonlyRejection, issuesOf } from "./errors.ts";
import type { AccessMode } from "./model.ts";
import type { HttpMethod, Platform } from "./ports.ts";

export type { AccessMode };

type ParamNames<P extends string> = P extends `${string}{${infer Name}}${infer Rest}` ? Name | ParamNames<Rest> : never;

export type PathParams<P extends string> = { readonly [Name in ParamNames<P>]: string };

export interface Route<P extends string, Q extends z.ZodType, B extends z.ZodType | null, R extends z.ZodType> {
  readonly method: HttpMethod;
  readonly path: P;
  readonly planes: readonly AccessMode[];
  readonly write: boolean;
  readonly query: Q;
  readonly body: B;
  readonly response: R;
  readonly status: 200 | 202 | 204;
}

export type AnyRoute = Route<string, z.ZodType, z.ZodType | null, z.ZodType>;

export interface RouteInput<P extends string, Q extends z.ZodType, B extends z.ZodType | null> {
  readonly params: PathParams<P>;
  readonly query: z.input<Q>;
  readonly body: B extends z.ZodType ? z.input<B> : null;
  readonly signal?: AbortSignal;
}

export type InputOf<T> = T extends Route<infer P, infer Q, infer B, z.ZodType> ? RouteInput<P, Q, B> : never;

export type OutputOf<T> = T extends Route<string, z.ZodType, z.ZodType | null, infer R> ? z.output<R> : never;

export const defineRoute = <P extends string, Q extends z.ZodType, B extends z.ZodType | null, R extends z.ZodType>(
  route: Route<P, Q, B, R>,
): Route<P, Q, B, R> => Object.freeze(route);

export const routeName = (route: AnyRoute): string => `${route.method} ${route.path}`;

export const paramNames = (path: string): string[] => [...path.matchAll(/\{([^}]+)\}/g)].map((match) => match[1] ?? "");

export const NoQuery = z.strictObject({});

const ErrorBody = z.strictObject({ code: z.string(), message: z.string(), details: z.unknown().optional() });

const fillPath = (path: string, params: Readonly<Record<string, string>>): string =>
  path.replace(/\{([^}]+)\}/g, (_whole, name: string) => {
    const value = params[name];
    if (value === undefined) {
      throw new TypeError(`${path} needs the path parameter ${name}`);
    }
    return encodeURIComponent(value);
  });

const queryString = (query: unknown): string => {
  if (query === null || typeof query !== "object") {
    return "";
  }
  const pairs = Object.entries(query).filter(([, value]) => value !== undefined);
  if (pairs.length === 0) {
    return "";
  }
  return `?${pairs.map(([key, value]) => `${encodeURIComponent(key)}=${encodeURIComponent(String(value))}`).join("&")}`;
};

interface BaseInput {
  readonly params: Readonly<Record<string, string>>;
  readonly query: unknown;
  readonly body: unknown;
  readonly signal?: AbortSignal;
}

export interface DeskClient {
  readonly accessMode: AccessMode;
  readonly call: <T extends AnyRoute>(route: T, input: InputOf<T>) => Promise<OutputOf<T>>;
}

type Dependencies = Pick<Platform, "http" | "log">;

export const createDeskClient = (platform: Dependencies, accessMode: AccessMode): DeskClient => {
  const violation = (route: AnyRoute, issues: ContractError["issues"]): ContractError => {
    const error = new ContractError(routeName(route), issues);
    platform.log("error", "desk.contract_violation", { route: error.route, issues: error.issues });
    return error;
  };

  const parseJson = (route: AnyRoute, status: number, text: string): unknown => {
    try {
      return JSON.parse(text);
    } catch (error) {
      throw violation(route, [{ path: "", message: `status ${status} with a body that is not JSON: ${String(error)}` }]);
    }
  };

  const send = async (route: AnyRoute, input: BaseInput): Promise<unknown> => {
    if (accessMode === "readonly" && (route.write || !route.planes.includes("readonly"))) {
      throw new ReadonlyRejection(routeName(route));
    }
    const query = route.query.safeParse(input.query);
    if (!query.success) {
      throw new TypeError(`${routeName(route)} query: ${z.prettifyError(query.error)}`);
    }
    let body: string | Blob | null = null;
    if (route.body !== null) {
      const parsed = route.body.safeParse(input.body);
      if (!parsed.success) {
        throw new TypeError(`${routeName(route)} body: ${z.prettifyError(parsed.error)}`);
      }
      body = parsed.data instanceof Blob ? parsed.data : JSON.stringify(parsed.data);
    }
    const path = `${fillPath(route.path, input.params)}${queryString(query.data)}`;
    const response = await platform.http({ method: route.method, path, body, signal: input.signal ?? null });
    if (response.status === route.status) {
      const data = route.status === 204 ? null : parseJson(route, response.status, response.text);
      const parsed = route.response.safeParse(data);
      if (!parsed.success) {
        throw violation(route, issuesOf(parsed.error));
      }
      return parsed.data;
    }
    if (response.text === "" && (response.status === 404 || response.status === 405)) {
      throw new NoRouteError(response.status, route.method, path);
    }
    if (response.status >= 200 && response.status < 300) {
      throw violation(route, [{ path: "", message: `answered ${response.status}, the route promises ${route.status}` }]);
    }
    const error = ErrorBody.safeParse(parseJson(route, response.status, response.text));
    if (!error.success) {
      throw violation(route, [
        { path: "", message: `status ${response.status} with an error body that is not {code, message, details?}` },
        ...issuesOf(error.error),
      ]);
    }
    throw new DeskError(response.status, error.data.code, error.data.message, error.data.details);
  };

  const call = <T extends AnyRoute>(route: T, input: InputOf<T>): Promise<OutputOf<T>> =>
    send(route, input) as Promise<OutputOf<T>>;

  return Object.freeze({ accessMode, call });
};
