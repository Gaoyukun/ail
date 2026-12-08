import type { HttpMethod } from "./ports.ts";

export interface ContractIssue {
  readonly path: string;
  readonly message: string;
}

export class DeskError extends Error {
  readonly status: number;
  readonly code: string;
  readonly details: unknown;

  constructor(status: number, code: string, message: string, details: unknown) {
    super(message);
    this.name = "DeskError";
    this.status = status;
    this.code = code;
    this.details = details;
  }
}

export class NoRouteError extends Error {
  readonly status: number;
  readonly method: HttpMethod;
  readonly path: string;

  constructor(status: number, method: HttpMethod, path: string) {
    super(`${method} ${path} answered ${status} with an empty body: this plane has no such route`);
    this.name = "NoRouteError";
    this.status = status;
    this.method = method;
    this.path = path;
  }
}

export class ContractError extends Error {
  readonly route: string;
  readonly issues: readonly ContractIssue[];

  constructor(route: string, issues: readonly ContractIssue[]) {
    super(`${route} broke its contract: ${issues.map((issue) => `${issue.path || "(root)"}: ${issue.message}`).join("; ")}`);
    this.name = "ContractError";
    this.route = route;
    this.issues = issues;
  }
}

export class ReadonlyRejection extends Error {
  readonly route: string;

  constructor(route: string) {
    super(`${route} is not available on a readonly runtime`);
    this.name = "ReadonlyRejection";
    this.route = route;
  }
}

export interface ErrorSummary {
  readonly code: string;
  readonly message: string;
}

export const describeError = (error: unknown): ErrorSummary => {
  if (error instanceof DeskError) {
    return { code: error.code, message: error.message };
  }
  if (error instanceof NoRouteError) {
    return { code: "NO_ROUTE", message: error.message };
  }
  if (error instanceof ContractError) {
    return { code: "CONTRACT_VIOLATION", message: error.message };
  }
  if (error instanceof ReadonlyRejection) {
    return { code: "READONLY", message: error.message };
  }
  if (error instanceof Error) {
    return { code: error.name, message: error.message };
  }
  return { code: "UNKNOWN", message: String(error) };
};

export const issuesOf = (error: { readonly issues: readonly { readonly path: readonly PropertyKey[]; readonly message: string }[] }): ContractIssue[] =>
  error.issues.map((issue) => ({ path: issue.path.map(String).join("."), message: issue.message }));
