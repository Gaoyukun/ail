import { describe, expect, it } from "vitest";
import { createDeskClient } from "../../src/domain/desk-client.ts";
import { createDeskState } from "../../src/domain/desk-state.ts";
import { createImplicitPreference } from "../../src/domain/implicit-preference.ts";
import { ColumnsPreference, RightTabPreference } from "../../src/domain/preferences.ts";
import type { HttpRequest, HttpResponse } from "../../src/domain/ports.ts";
import { createDeskQueries, createQueryClient } from "../../src/domain/queries.ts";
import { json } from "../support/http.ts";
import { createFakePlatform, eventsOf, settle } from "../support/platform.ts";

const KEY = "/api/state/shell/layout/right_tab";

const setup = (readonly: boolean, put: (request: HttpRequest) => HttpResponse) => {
  const fake = createFakePlatform();
  const desk = createDeskClient(fake.platform, "control");
  const state = createDeskState(fake.platform, desk, createQueryClient(), createDeskQueries(desk, Promise.resolve()));
  fake.http.handle((request) => {
    if (request.method === "PUT") {
      return put(request);
    }
    if (request.path === KEY) {
      return json(200, { value: "router", version: 9, updated_us: 9 });
    }
    return json(200, { entries: [{ object: "layout", key: "right_tab", value: "board", version: 2, updated_us: 1 }] });
  });
  const tab = createImplicitPreference(fake.platform, state, RightTabPreference, readonly);
  const off = tab.subscribe(() => undefined);
  return { fake, tab, off };
};

const writes = (requests: readonly HttpRequest[]) =>
  requests.filter((request) => request.method === "PUT").map(({ path, body }) => ({ path, body }));

describe("f_7_implicit_preference", () => {
  it("f_7_implicit_preference_commit_writes_against_the_server_version", async () => {
    const { fake, tab, off } = setup(false, () => json(200, { version: 3, updated_us: 5 }));
    await settle();
    expect(tab.getState()).toBe("board");
    tab.set("reports");
    expect(tab.getState()).toBe("reports");
    expect(writes(fake.http.requests())).toEqual([]);
    tab.commit("terminals");
    await settle();
    expect(tab.getState()).toBe("terminals");
    expect(writes(fake.http.requests())).toEqual([{ path: KEY, body: JSON.stringify({ value: "terminals", if_version: 2 }) }]);
    off();
  });

  it("f_7_implicit_preference_commit_before_the_server_value_waits_for_it", async () => {
    const { fake, tab, off } = setup(false, () => json(200, { version: 3, updated_us: 5 }));
    tab.commit("terminals");
    expect(tab.getState()).toBe("terminals");
    await settle();
    expect(writes(fake.http.requests())).toEqual([{ path: KEY, body: JSON.stringify({ value: "terminals", if_version: 2 }) }]);
    expect(eventsOf(fake.logs(), "desk_state.write_skipped")).toEqual([]);
    expect(tab.getState()).toBe("terminals");
    off();
  });

  it("f_7_implicit_preference_conflict_takes_the_server_value_and_logs", async () => {
    const { fake, tab, off } = setup(false, () => json(409, { code: "STATE_CONFLICT", message: "version moved" }));
    await settle();
    tab.commit("terminals");
    await settle();
    expect(tab.getState()).toBe("router");
    expect(eventsOf(fake.logs(), "desk_state.conflict").map((entry) => entry.fields)).toEqual([
      { state: "shell/layout/right_tab", version: 9 },
    ]);
    off();
  });

  it("f_7_implicit_preference_readonly_keeps_the_value_without_writing", async () => {
    const { fake, tab, off } = setup(true, () => json(200, { version: 3, updated_us: 5 }));
    await settle();
    tab.commit("terminals");
    await settle();
    expect(tab.getState()).toBe("terminals");
    expect(writes(fake.http.requests())).toEqual([]);
    off();
  });

  it("f_7_implicit_preference_columns_schema_rejects_bad_widths", () => {
    expect(ColumnsPreference.schema.safeParse(ColumnsPreference.initial).success).toBe(true);
    expect(
      ColumnsPreference.schema.safeParse({ left: { width: 0, open: true }, right: { width: 400, open: true } }).success,
    ).toBe(false);
    expect(ColumnsPreference.schema.safeParse({ left: { width: 260, open: true } }).success).toBe(false);
  });
});
