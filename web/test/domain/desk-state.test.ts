import { describe, expect, it } from "vitest";
import { createDeskClient } from "../../src/domain/desk-client.ts";
import type { AccessMode } from "../../src/domain/desk-client.ts";
import { createDeskState } from "../../src/domain/desk-state.ts";
import { ContractError } from "../../src/domain/errors.ts";
import { LanguagePreference, ThemePreference } from "../../src/domain/preferences.ts";
import { createDeskQueries, createQueryClient } from "../../src/domain/queries.ts";
import { json } from "../support/http.ts";
import { createFakePlatform, eventsOf, settle } from "../support/platform.ts";
import type { FakePlatform } from "../support/platform.ts";

const setup = (accessMode: AccessMode): { readonly fake: FakePlatform; readonly state: ReturnType<typeof createDeskState> } => {
  const fake = createFakePlatform();
  const desk = createDeskClient(fake.platform, accessMode);
  const queryClient = createQueryClient();
  const state = createDeskState(fake.platform, desk, queryClient, createDeskQueries(desk, Promise.resolve()));
  return { fake, state };
};

const entry = (key: string, value: unknown, version: number) => ({ object: "global", key, value, version, updated_us: 1 });

describe("f_5_desk_state", () => {
  it("f_5_desk_state_reads_namespace_object_and_defaults_missing_keys", async () => {
    const { fake, state } = setup("control");
    fake.http.handle(() => json(200, { entries: [entry("language", "en", 3)] }));
    const language = state.store(LanguagePreference);
    const theme = state.store(ThemePreference);
    expect(state.store(LanguagePreference)).toBe(language);
    const offLanguage = language.subscribe(() => undefined);
    const offTheme = theme.subscribe(() => undefined);
    await settle();
    expect(language.getState()).toEqual({ status: "ready", value: "en", version: 3 });
    expect(theme.getState()).toEqual({ status: "ready", value: "default", version: 0 });
    expect(fake.http.paths()).toEqual(["/api/state/shell?objects=global"]);
    offLanguage();
    offTheme();
  });

  it("f_5_desk_state_value_off_schema_is_contract_error_and_logged", async () => {
    const { fake, state } = setup("control");
    fake.http.handle(() => json(200, { entries: [entry("language", "fr", 1)] }));
    const language = state.store(LanguagePreference);
    const off = language.subscribe(() => undefined);
    await settle();
    const value = language.getState();
    expect(value.status).toBe("error");
    expect(value.status === "error" ? value.error : null).toBeInstanceOf(ContractError);
    expect(eventsOf(fake.logs(), "desk_state.contract_violation")).toHaveLength(1);
    off();
  });

  it("f_5_desk_state_conflict_is_not_overwritten", async () => {
    const { fake, state } = setup("control");
    fake.http.handle((request) =>
      request.method === "PUT"
        ? json(409, { code: "STATE_CONFLICT", message: "version moved" })
        : json(200, { value: "zh", version: 7, updated_us: 9 }),
    );
    const saved = await state.save(LanguagePreference, "en", 3);
    expect(saved).toEqual({ ok: false, conflict: { value: "zh", version: 7 } });
    expect(fake.http.requests().map(({ method, path, body }) => ({ method, path, body }))).toEqual([
      { method: "PUT", path: "/api/state/shell/global/language", body: JSON.stringify({ value: "en", if_version: 3 }) },
      { method: "GET", path: "/api/state/shell/global/language", body: null },
    ]);
  });

  it("f_5_desk_state_save_returns_new_version", async () => {
    const { fake, state } = setup("control");
    fake.http.handle(() => json(200, { version: 4, updated_us: 9 }));
    await expect(state.save(LanguagePreference, "en", 3)).resolves.toEqual({ ok: true, version: 4 });
  });

  it("f_5_desk_state_save_rejects_values_off_schema_without_request", async () => {
    const { fake, state } = setup("control");
    await expect(state.save(ThemePreference, "no spaces allowed", 0)).rejects.toBeInstanceOf(TypeError);
    expect(fake.http.requests()).toEqual([]);
  });
});
