import { z } from "zod";
import { INTERACTION_KINDS } from "./model.ts";
import type { ChatBlock, EntityRef } from "./model.ts";

export const CHANGE_KINDS = Object.freeze([
  "clients",
  "artifacts",
  "sessions",
  "session",
  "config",
  "ui",
  "desk_state",
  "goals",
  "goal",
  "workflow",
  "events",
  "reports",
  "jobs",
  "terminals",
  "switches",
  "journal",
] as const);

export type ChangeKind = (typeof CHANGE_KINDS)[number];

const Seq = z.number().int().nonnegative();

const WatchId = z.number().int().nonnegative();

export const ChatBlockSchema: z.ZodType<ChatBlock> = z.strictObject({
  seq: Seq,
  turn_id: z.string(),
  context_epoch: z.number().int().nonnegative(),
  kind: z.enum(["user_message", "assistant_message", "context_injection", "event_envelope", "system_info"]),
  origin_kind: z.enum(["human", "router", "architect", "module_owner", "worker", "engine", "plugin"]).nullable(),
  summary: z.string(),
  content: z.json(),
  at: z.number().int(),
});

export type { ChatBlock };

export const EntityRefSchema: z.ZodType<EntityRef> = z.discriminatedUnion("kind", [
  z.strictObject({ kind: z.literal("human") }),
  z.strictObject({ kind: z.literal("desk") }),
  z.strictObject({ kind: z.literal("router"), session_id: z.string() }),
  z.strictObject({ kind: z.literal("workflow"), id: z.string() }),
  z.strictObject({ kind: z.literal("session"), id: z.string() }),
  z.strictObject({ kind: z.literal("job"), id: z.string() }),
  z.strictObject({ kind: z.literal("resource"), key: z.string(), client: z.string() }),
  z.strictObject({ kind: z.literal("client"), name: z.string() }),
  z.strictObject({ kind: z.literal("project"), name: z.string() }),
  z.strictObject({ kind: z.literal("plugin"), id: z.string() }),
]);

export const HelloFrame = z.strictObject({
  t: z.literal("hello"),
  shell_build: z.string().nullable(),
  access_mode: z.enum(["control", "readonly"]),
});

export const BlocksFrame = z.strictObject({
  t: z.literal("blocks"),
  watch_id: WatchId,
  session_id: z.string(),
  blocks: z.array(ChatBlockSchema).min(1),
});

export const CaughtUpFrame = z.strictObject({
  t: z.literal("caught_up"),
  watch_id: WatchId,
  session_id: z.string(),
  seq: Seq,
});

export const DeltaFrame = z.strictObject({
  t: z.literal("delta"),
  session_id: z.string(),
  turn_id: z.string(),
  kind: z.enum(["text", "thought", "tool"]),
  text: z.string(),
});

export const ChangedFrame = z.strictObject({
  t: z.literal("changed"),
  kind: z.enum(CHANGE_KINDS),
  id: z.string().nullable(),
});

export const PingFrame = z.strictObject({ t: z.literal("ping") });

export const ErrorFrame = z.strictObject({
  t: z.literal("error"),
  code: z.string(),
  message: z.string(),
  watch_id: WatchId.nullable(),
  session_id: z.string().nullable(),
});

export const InteractionFrame = z.strictObject({
  t: z.literal("interaction"),
  seq: Seq,
  at: z.number().int(),
  kind: z.enum(INTERACTION_KINDS),
  from: EntityRefSchema,
  to: EntityRefSchema,
  goal_id: z.string().nullable(),
  detail: z.record(z.string(), z.union([z.string(), z.number(), z.boolean(), z.null()])),
});

export const LiveFrame = z.discriminatedUnion("t", [
  HelloFrame,
  BlocksFrame,
  CaughtUpFrame,
  DeltaFrame,
  ChangedFrame,
  PingFrame,
  ErrorFrame,
  InteractionFrame,
]);

export type LiveFrame = z.output<typeof LiveFrame>;
export type HelloFrame = z.output<typeof HelloFrame>;
export type BlocksFrame = z.output<typeof BlocksFrame>;
export type CaughtUpFrame = z.output<typeof CaughtUpFrame>;
export type DeltaFrame = z.output<typeof DeltaFrame>;
export type ChangedFrame = z.output<typeof ChangedFrame>;
export type ErrorFrame = z.output<typeof ErrorFrame>;
export type InteractionFrame = z.output<typeof InteractionFrame>;
