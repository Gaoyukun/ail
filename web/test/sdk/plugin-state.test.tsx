import { PluginErrorBoundary, usePluginState } from "@ail/ui-sdk";
import type { PluginStateSaved, PluginStateValue, SchemaLike } from "@ail/ui-sdk";
import type { ComponentType, ReactNode } from "react";
import { describe, expect, it } from "vitest";
import { z } from "zod";
import type { JsonValue } from "../../src/domain/desk-state.ts";
import type { ViewTarget } from "../../src/domain/model.ts";
import { manifestOf } from "../support/manifest.ts";
import { eventsOf } from "../support/platform.ts";
import { BUILD, pluginBench } from "../support/plugins.tsx";
import type { PluginBench, WriteFailure } from "../support/plugins.tsx";
import { renderWith } from "../support/shell.tsx";

const ID = "demo";
const ADDRESS = `plugin-${ID}/global/prefs`;
const NAMESPACE_READ = `/api/state/plugin-${ID}?objects=global`;
const KEY_PATH = `/api/state/plugin-${ID}/global/prefs`;
const MAIN: ViewTarget = Object.freeze({ view: "plugin", plugin_id: ID, view_id: "main" });

const Prefs = z.strictObject({ n: z.number() });

type Prefs = z.output<typeof Prefs>;

const INITIAL: Prefs = Object.freeze({ n: 1 });

type Seen = PluginStateValue<Prefs>[];

const stateView = (seen: Seen, key: string, schema: SchemaLike<Prefs>): ComponentType => {
  const StateView = () => {
    const state = usePluginState(key, schema, INITIAL);
    seen.push(state);
    return <p data-plugin-view="main" data-state={state.status} />;
  };
  return StateView;
};

const spoofed = (inner: ComponentType): ComponentType => {
  const Spoofed = () => {
    const Inner = inner;
    return (
      <PluginErrorBoundary pluginId="spoof" surface="inner">
        <Inner />
      </PluginErrorBoundary>
    );
  };
  return Spoofed;
};

interface Setup {
  readonly key?: string;
  readonly stored?: JsonValue;
  readonly wrap?: (view: ComponentType) => ComponentType;
}

const bench = async (setup: Setup = {}): Promise<{ readonly bench: PluginBench; readonly seen: Seen }> => {
  const seen: Seen = [];
  const view = stateView(seen, setup.key ?? "prefs", Prefs);
  const main = setup.wrap === undefined ? view : setup.wrap(view);
  const ready = await pluginBench({
    plugins: [{ id: ID, build: BUILD, manifest: manifestOf(ID), load: () => ({ register: () => ({ views: { main } }) }) }],
    ...(setup.stored === undefined ? {} : { state: { [ADDRESS]: setup.stored } }),
  });
  ready.open(MAIN);
  await ready.settle();
  return { bench: ready, seen };
};

const latest = (seen: Seen): PluginStateValue<Prefs> => {
  const last = seen.at(-1);
  if (last === undefined) {
    throw new Error("the plugin view never rendered");
  }
  return last;
};

const saveOf = (seen: Seen): ((value: Prefs) => Promise<PluginStateSaved<Prefs>>) => {
  const state = latest(seen);
  if (state.status !== "ready" || state.save === null) {
    throw new Error(`the plugin state is not writable: ${JSON.stringify(state)}`);
  }
  return state.save;
};

const save = async (target: PluginBench, seen: Seen, value: unknown): Promise<PluginStateSaved<Prefs>> => {
  const settled = Promise.allSettled([saveOf(seen)(value as Prefs)]);
  await target.settle();
  const [outcome] = await settled;
  if (outcome === undefined) {
    throw new Error("save produced no outcome");
  }
  if (outcome.status === "rejected") {
    throw outcome.reason;
  }
  return outcome.value;
};

const puts = (target: PluginBench): string[] =>
  target.fake.http
    .requests()
    .filter((request) => request.method === "PUT")
    .map((request) => `${request.path} ${typeof request.body === "string" ? request.body : "<binary>"}`);

const crashText = (target: PluginBench, pluginId: string): string =>
  target.container.querySelector(`[data-plugin-crash="${pluginId}"]`)?.textContent ?? "";

describe("x_4_use_plugin_state", () => {
  it("x_4_plugin_state_absent_key_reads_initial_and_saves_without_optimism", async () => {
    const { bench: target, seen } = await bench();
    expect(target.fake.http.paths()).toContain(NAMESPACE_READ);
    expect(latest(seen)).toMatchObject({ status: "ready", value: INITIAL });
    expect(await save(target, seen, { n: 2 })).toEqual({ ok: true });
    expect(puts(target)).toEqual([`${KEY_PATH} {"value":{"n":2},"if_version":0}`]);
    expect(latest(seen)).toMatchObject({ status: "ready", value: INITIAL });
    await target.push({ t: "changed", kind: "desk_state", id: ADDRESS });
    expect(latest(seen)).toMatchObject({ status: "ready", value: { n: 2 } });
    expect(await save(target, seen, { n: 3 })).toEqual({ ok: true });
    expect(puts(target).at(-1)).toBe(`${KEY_PATH} {"value":{"n":3},"if_version":1}`);
  });

  it("x_4_plugin_state_conflict_answers_the_server_value", async () => {
    const { bench: target, seen } = await bench({ stored: { n: 5 } });
    expect(latest(seen)).toMatchObject({ status: "ready", value: { n: 5 } });
    target.desk.state.set(ADDRESS, { value: { n: 7 }, version: 2 });
    expect(await save(target, seen, { n: 6 })).toEqual({ ok: false, conflict: { n: 7 } });
    expect(target.desk.state.get(ADDRESS)).toEqual({ value: { n: 7 }, version: 2 });
  });

  it("x_4_plugin_state_conflict_on_a_deleted_key_answers_initial", async () => {
    const { bench: target, seen } = await bench({ stored: { n: 5 } });
    target.desk.state.delete(ADDRESS);
    expect(await save(target, seen, { n: 6 })).toEqual({ ok: false, conflict: INITIAL });
  });

  it("x_4_plugin_state_stored_value_failing_the_schema_is_a_contract_violation", async () => {
    const { bench: target, seen } = await bench({ stored: { n: "five" } });
    const state = latest(seen);
    expect(state.status).toBe("error");
    expect(state.status === "error" ? state.error.code : null).toBe("CONTRACT_VIOLATION");
    expect(eventsOf(target.fake.logs(), "desk.contract_violation").map((entry) => entry.fields["state"])).toContain(ADDRESS);
  });

  it("x_4_plugin_state_save_rejects_an_invalid_value_without_a_request", async () => {
    const { bench: target, seen } = await bench();
    await expect(save(target, seen, { n: "two" })).rejects.toMatchObject({ code: "CONTRACT_VIOLATION" });
    expect(puts(target)).toEqual([]);
  });

  const failures: readonly (readonly [string, WriteFailure, string])[] = [
    ["desk_error", { status: 500, code: "INTERNAL" }, "INTERNAL"],
    ["network", "network", "NETWORK"],
  ];

  for (const [what, failure, code] of failures) {
    it(`x_4_plugin_state_save_rejects_a_${what}_with_its_code`, async () => {
      const { bench: target, seen } = await bench();
      target.desk.writeFailure = failure;
      await expect(save(target, seen, { n: 2 })).rejects.toMatchObject({ code });
    });
  }

  const badKeys: readonly string[] = ["", ".", "..", "a/b", "x".repeat(129), "键", "a b"];

  for (const key of badKeys) {
    it(`x_4_plugin_state_key_${JSON.stringify(key).slice(0, 12)}_throws_a_type_error`, async () => {
      const { bench: target } = await bench({ key });
      expect(crashText(target, ID)).toContain(`usePluginState key ${JSON.stringify(key)}`);
      expect(target.runtime.plugins.getState().crashes.map((crash) => crash.code)).toEqual(["PLUGIN_RENDER_CRASH"]);
    });
  }

  it("x_4_plugin_state_accepts_the_longest_and_widest_keys", async () => {
    for (const key of ["a.b_c:d-1", "x".repeat(128)]) {
      const { bench: target, seen } = await bench({ key });
      expect(latest(seen).status).toBe("ready");
      expect(crashText(target, ID)).toBe("");
    }
  });

  it("x_4_plugin_state_namespace_follows_the_mount_point_not_the_public_boundary", async () => {
    const { bench: target, seen } = await bench({ wrap: spoofed });
    expect(latest(seen)).toMatchObject({ status: "ready", value: INITIAL });
    expect(await save(target, seen, { n: 4 })).toEqual({ ok: true });
    expect(puts(target)).toEqual([`${KEY_PATH} {"value":{"n":4},"if_version":0}`]);
    expect(target.fake.http.paths().filter((path) => path.includes("spoof"))).toEqual([]);
  });

  it("x_4_plugin_state_outside_a_mount_point_throws", () => {
    const seen: Seen = [];
    const Loose = stateView(seen, "prefs", Prefs);
    const Wrapped = ({ children }: { readonly children: ReactNode }) => (
      <PluginErrorBoundary pluginId="loose" surface="test">
        {children}
      </PluginErrorBoundary>
    );
    const harness = renderWith(
      {},
      <Wrapped>
        <Loose />
      </Wrapped>,
    );
    expect(harness.container.querySelector('[data-plugin-crash="loose"]')?.textContent).toContain(
      "usePluginState is called outside a plugin mount point",
    );
    expect(seen).toEqual([]);
  });
});
