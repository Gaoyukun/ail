import { describe, expect, it } from "vitest";
import { createDeskClient } from "../../src/domain/desk-client.ts";
import { ContractError, DeskError, NoRouteError, ReadonlyRejection } from "../../src/domain/errors.ts";
import { Capabilities, StateNamespace, StatePut } from "../../src/domain/routes.ts";
import { json } from "../support/http.ts";
import { createFakePlatform, eventsOf } from "../support/platform.ts";

const capabilities = { params: {}, query: {}, body: null } as const;

describe("f_5_desk_client", () => {
  it("f_5_desk_client_valid_response_is_parsed", async () => {
    const fake = createFakePlatform();
    fake.http.handle(() => json(200, { access_mode: "control" }));
    const desk = createDeskClient(fake.platform, "control");
    await expect(desk.call(Capabilities, capabilities)).resolves.toEqual({ access_mode: "control" });
    expect(fake.http.requests()).toEqual([{ method: "GET", path: "/api/capabilities", body: null, signal: null }]);
  });

  it("f_5_desk_client_response_off_schema_is_contract_error_and_logged", async () => {
    const fake = createFakePlatform();
    fake.http.handle(() => json(200, { access_mode: "admin" }));
    const desk = createDeskClient(fake.platform, "control");
    const failure = desk.call(Capabilities, capabilities);
    await expect(failure).rejects.toBeInstanceOf(ContractError);
    await expect(failure).rejects.toMatchObject({ route: "GET /api/capabilities" });
    const logged = eventsOf(fake.logs(), "desk.contract_violation");
    expect(logged).toHaveLength(1);
    expect(logged[0]?.level).toBe("error");
    expect(logged[0]?.fields).toMatchObject({ route: "GET /api/capabilities" });
  });

  it("f_5_desk_client_non_json_body_is_contract_error", async () => {
    const fake = createFakePlatform();
    fake.http.handle(() => ({ status: 200, text: "<html>" }));
    const desk = createDeskClient(fake.platform, "control");
    await expect(desk.call(Capabilities, capabilities)).rejects.toBeInstanceOf(ContractError);
    expect(eventsOf(fake.logs(), "desk.contract_violation")).toHaveLength(1);
  });

  it("f_5_desk_client_unpromised_success_status_is_contract_error", async () => {
    const fake = createFakePlatform();
    fake.http.handle(() => ({ status: 204, text: "" }));
    const desk = createDeskClient(fake.platform, "control");
    await expect(desk.call(Capabilities, capabilities)).rejects.toBeInstanceOf(ContractError);
  });

  it("f_5_desk_client_empty_404_and_405_are_no_route", async () => {
    for (const status of [404, 405]) {
      const fake = createFakePlatform();
      fake.http.handle(() => ({ status, text: "" }));
      const desk = createDeskClient(fake.platform, "control");
      const failure = desk.call(Capabilities, capabilities);
      await expect(failure).rejects.toBeInstanceOf(NoRouteError);
      await expect(failure).rejects.toMatchObject({ status, method: "GET", path: "/api/capabilities" });
      expect(eventsOf(fake.logs(), "desk.contract_violation")).toEqual([]);
    }
  });

  it("f_5_desk_client_error_body_is_desk_error", async () => {
    const fake = createFakePlatform();
    fake.http.handle(() => json(404, { code: "NOT_FOUND", message: "no such namespace" }));
    const desk = createDeskClient(fake.platform, "control");
    const failure = desk.call(StateNamespace, { params: { namespace: "shell" }, query: {}, body: null });
    await expect(failure).rejects.toBeInstanceOf(DeskError);
    await expect(failure).rejects.toMatchObject({ status: 404, code: "NOT_FOUND", message: "no such namespace" });
  });

  it("f_5_desk_client_error_body_off_schema_is_contract_error", async () => {
    const fake = createFakePlatform();
    fake.http.handle(() => json(500, { error: "boom" }));
    const desk = createDeskClient(fake.platform, "control");
    await expect(desk.call(Capabilities, capabilities)).rejects.toBeInstanceOf(ContractError);
    expect(eventsOf(fake.logs(), "desk.contract_violation")).toHaveLength(1);
  });

  it("f_5_desk_client_fills_path_query_and_body", async () => {
    const fake = createFakePlatform();
    fake.http.handle((request) =>
      request.method === "PUT" ? json(200, { version: 2, updated_us: 5 }) : json(200, { entries: [] }),
    );
    const desk = createDeskClient(fake.platform, "control");
    await desk.call(StateNamespace, { params: { namespace: "a b" }, query: { objects: "global" }, body: null });
    await desk.call(StatePut, {
      params: { namespace: "shell", object: "global", key: "language" },
      query: {},
      body: { value: "en", if_version: 1 },
    });
    expect(fake.http.requests().map(({ method, path, body }) => ({ method, path, body }))).toEqual([
      { method: "GET", path: "/api/state/a%20b?objects=global", body: null },
      { method: "PUT", path: "/api/state/shell/global/language", body: JSON.stringify({ value: "en", if_version: 1 }) },
    ]);
  });

  it("f_5_desk_client_readonly_rejects_without_request", async () => {
    const fake = createFakePlatform();
    const desk = createDeskClient(fake.platform, "readonly");
    await expect(desk.call(StateNamespace, { params: { namespace: "shell" }, query: {}, body: null })).rejects.toBeInstanceOf(
      ReadonlyRejection,
    );
    await expect(
      desk.call(StatePut, { params: { namespace: "shell", object: "global", key: "language" }, query: {}, body: { value: "en" } }),
    ).rejects.toBeInstanceOf(ReadonlyRejection);
    expect(fake.http.requests()).toEqual([]);
  });
});
