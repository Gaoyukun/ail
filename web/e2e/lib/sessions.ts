import { z } from "zod";
import { MAIN_CLIENT } from "./instance.ts";
import type { Instance } from "./instance.ts";
import { poll } from "./time.ts";

const TURN_TIMEOUT_MS = 60_000;

const Created = z.looseObject({ session_id: z.string() });
const Receipt = z.looseObject({ session_id: z.string(), turn_id: z.string().nullable() });
const Turn = z.looseObject({
  id: z.string(),
  seq: z.number(),
  trigger: z.string(),
  ended_at: z.number().nullable(),
  outcome: z.string().nullable(),
});
const Detail = z.looseObject({ status: z.string(), error: z.string().nullable(), turns: z.array(Turn) });

export type Turn = z.output<typeof Turn>;

type Control = Pick<Instance, "control">;

export const controlJson = async (instance: Control, method: string, path: string, body?: unknown): Promise<unknown> => {
  const answer = await instance.control(method, path, body);
  if (answer.status !== 200) {
    throw new Error(`${method} ${path} answered ${answer.status}: ${answer.text}`);
  }
  const parsed: unknown = JSON.parse(answer.text);
  return parsed;
};

const turnsOf = async (instance: Control, sessionId: string): Promise<z.output<typeof Detail>> =>
  Detail.parse(await controlJson(instance, "GET", `/api/sessions/${sessionId}`));

export const startUserSession = async (instance: Instance, permissions: readonly string[]): Promise<string> => {
  const created = Created.parse(
    await controlJson(instance, "POST", "/api/sessions", { client: MAIN_CLIENT, harness: "claude", permissions }),
  );
  return created.session_id;
};

const Clients = z.looseObject({ items: z.array(z.looseObject({ name: z.string(), home: z.string().nullable() })) });

export const homeOf = async (instance: Instance, client: string): Promise<string> => {
  const clients = Clients.parse(await controlJson(instance, "GET", "/api/clients"));
  const home = clients.items.find((item) => item.name === client)?.home ?? null;
  if (home === null) {
    throw new Error(`${client} reports no home directory: ${JSON.stringify(clients.items)}`);
  }
  return home;
};

const Opened = z.looseObject({ cwd: z.string(), permissions: z.array(z.string()), owner: z.string() });

export const openedSession = (instance: Instance, sessionId: string): Promise<z.output<typeof Opened>> =>
  poll(`session ${sessionId} opening its working directory`, TURN_TIMEOUT_MS, async () => {
    const detail = Opened.parse(await controlJson(instance, "GET", `/api/sessions/${sessionId}`));
    return detail.cwd === "" ? null : detail;
  });

export const waitForTurn = (
  instance: Control,
  sessionId: string,
  what: string,
  match: (turn: Turn) => boolean,
): Promise<Turn> =>
  poll(`session ${sessionId} ${what}`, TURN_TIMEOUT_MS, async () => {
    const detail = await turnsOf(instance, sessionId);
    return detail.turns.find(match) ?? null;
  });

export const runSteps = (instance: Control, sessionId: string, steps: readonly unknown[]): Promise<Turn> =>
  runMessage(instance, sessionId, JSON.stringify(steps));

export const runMessage = async (instance: Control, sessionId: string, text: string): Promise<Turn> => {
  const before = Math.max(0, ...(await turnsOf(instance, sessionId)).turns.map((turn) => turn.seq));
  const receipt = Receipt.parse(await controlJson(instance, "POST", `/api/sessions/${sessionId}/messages`, { text }));
  const mine = (turn: Turn): boolean =>
    receipt.turn_id === null ? turn.seq > before && turn.trigger === "user_message" : turn.id === receipt.turn_id;
  const turn = await waitForTurn(
    instance,
    sessionId,
    "ending the turn of its step message",
    (item) => mine(item) && item.ended_at !== null,
  );
  if (turn.outcome !== "completed") {
    const detail = await turnsOf(instance, sessionId);
    throw new Error(
      `session ${sessionId} turn ${turn.id} ended ${turn.outcome ?? "without an outcome"} (session ${detail.status}: ${detail.error ?? "no error"})`,
    );
  }
  return turn;
};
