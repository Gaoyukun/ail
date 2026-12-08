import type { ChatBlock } from "../../runtime/react.tsx";
import type { ReadOutput } from "../../runtime/reads.tsx";
import type { Client, Session } from "../../runtime/views.tsx";

export type Shortcut = ReadOutput<"ShortcutList">["items"][number];

export const OUTPUT_KEPT = 20_000;

export const shortcutRole = (name: string): string => `shortcut:${name}`;

export interface MachineShortcuts {
  readonly client: string;
  readonly connected: boolean;
  readonly shortcuts: readonly Shortcut[];
}

export const shortcutsByMachine = (
  shortcuts: readonly Shortcut[],
  projects: readonly { readonly name: string; readonly client: string }[],
  clients: readonly Pick<Client, "name" | "online">[],
): readonly MachineShortcuts[] => {
  const groups: { client: string; shortcuts: Shortcut[] }[] = [];
  for (const shortcut of shortcuts) {
    const project = projects.find((item) => item.name === shortcut.project);
    if (project === undefined) {
      throw new Error(`shortcut ${shortcut.name} runs in project ${shortcut.project}, which GET /api/projects does not list`);
    }
    const group = groups.find((item) => item.client === project.client);
    if (group === undefined) {
      groups.push({ client: project.client, shortcuts: [shortcut] });
    } else {
      group.shortcuts.push(shortcut);
    }
  }
  return groups.map((group) => ({ ...group, connected: clients.some((client) => client.name === group.client && client.online) }));
};

export const latestRun = (sessions: readonly Session[], name: string): Session | null =>
  sessions
    .filter((session) => session.role === shortcutRole(name))
    .reduce<Session | null>((latest, session) => (latest === null || session.created_at > latest.created_at ? session : latest), null);

export type RunState =
  | { readonly kind: "never" }
  | { readonly kind: "running"; readonly at: number }
  | { readonly kind: "done"; readonly at: number; readonly output: string }
  | { readonly kind: "exit"; readonly code: number; readonly at: number; readonly output: string }
  | { readonly kind: "failed"; readonly error: string; readonly at: number; readonly output: string };

const textOf = (content: unknown): string => {
  if (typeof content === "string") {
    return content;
  }
  if (content !== null && typeof content === "object" && "text" in content && typeof content.text === "string") {
    return content.text;
  }
  throw new Error(`a shortcut's reply is neither text nor {text}: ${JSON.stringify(content)}`);
};

const failureOf = (content: unknown): { readonly exitCode: number | null; readonly output: string; readonly message: string | null } => {
  if (content === null || typeof content !== "object") {
    throw new Error(`a shortcut's failure is not an object: ${JSON.stringify(content)}`);
  }
  const exitCode = "exit_code" in content && typeof content.exit_code === "number" ? content.exit_code : null;
  const output = "output_tail" in content && typeof content.output_tail === "string" ? content.output_tail : "";
  const message = "message" in content && typeof content.message === "string" ? content.message : null;
  return { exitCode, output, message };
};

const kept = (output: string): string => (output.length > OUTPUT_KEPT ? output.slice(-OUTPUT_KEPT) : output);

const lastOf = (blocks: readonly ChatBlock[], kind: ChatBlock["kind"]): ChatBlock | undefined => blocks.filter((block) => block.kind === kind).at(-1);

export const runState = (session: Pick<Session, "status" | "error" | "created_at"> | null, blocks: readonly ChatBlock[]): RunState => {
  if (session === null) {
    return { kind: "never" };
  }
  if (session.status === "failed") {
    const block = lastOf(blocks, "system_info");
    const failure = block === undefined ? { exitCode: null, output: "", message: null } : failureOf(block.content);
    const at = block?.at ?? session.created_at;
    if (failure.exitCode !== null) {
      return { kind: "exit", code: failure.exitCode, at, output: kept(failure.output) };
    }
    return { kind: "failed", error: session.error ?? failure.message ?? "", at, output: kept(failure.output) };
  }
  const reply = lastOf(blocks, "assistant_message");
  if (session.status !== "ready" || reply === undefined) {
    return { kind: "running", at: session.created_at };
  }
  return { kind: "done", at: reply.at, output: kept(textOf(reply.content)) };
};

export const lastLine = (output: string): string => {
  const lines = output.split("\n").map((line) => line.replace(/\r$/, ""));
  return lines.filter((line) => line.trim() !== "").at(-1) ?? "";
};
