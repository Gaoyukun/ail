import { act, fireEvent } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { CfgSection } from "../../../src/views/config/CfgSection.tsx";
import { mountView, reply } from "../desk.tsx";
import type { ViewBench } from "../desk.tsx";

const BINDING = Object.freeze({ scope: "tier", key: "default", harness: "claude", model: null, thinking: null, client_name: null });

const ROUTES = Object.freeze({
  "GET /api/cfg/harness-bindings": { items: [BINDING] },
  "GET /api/cfg/resource-capacity": { items: [{ resource: "core:harness:claude", client_name: "workstation", capacity: 2 }] },
  "GET /api/cfg/plugin-envelopes": { items: [] },
  "PUT /api/cfg/harness-bindings": { items: [] },
  "PUT /api/cfg/resource-capacity": { items: [] },
  "PUT /api/cfg/plugin-envelopes": { items: [] },
});

const need = <T extends Element>(root: ParentNode, selector: string): T => {
  const found = root.querySelector<T>(selector);
  if (found === null) {
    throw new Error(`nothing matches ${selector}`);
  }
  return found;
};

const tableWithRows = async (bench: ViewBench, table: string): Promise<Element> => {
  await bench.find(`form[data-cfg-table='${table}'] tr[data-cfg-row]`);
  return need(bench.container, `form[data-cfg-table='${table}']`);
};

const lastRow = (table: Element): Element => {
  const row = [...table.querySelectorAll("tr[data-cfg-row]")].at(-1);
  if (row === undefined) {
    throw new Error("the table has no row");
  }
  return row;
};

const type = (row: Element, column: string, value: string): void => {
  act(() => {
    fireEvent.change(need(row, `[data-column='${column}']`), { target: { value } });
  });
};

describe("f_9_config_cfg_tables", () => {
  it("f_9_config_cfg_tables_put_the_whole_table", async () => {
    const bench = await mountView(<CfgSection />, ROUTES);

    const bindings = await tableWithRows(bench, "harness-bindings");
    act(() => {
      fireEvent.click(need(bindings, "[data-add-row]"));
    });
    const binding = lastRow(bindings);
    type(binding, "scope", "role");
    type(binding, "key", " official/implement ");
    type(binding, "harness", "codex");
    type(binding, "model", "gpt-5");
    act(() => {
      fireEvent.submit(bindings);
    });
    await bench.settle();

    const capacity = await tableWithRows(bench, "resource-capacity");
    type(lastRow(capacity), "capacity", "3");
    act(() => {
      fireEvent.click(need(capacity, "[data-add-row]"));
    });
    type(lastRow(capacity), "resource", "core:terminal-pty");
    type(lastRow(capacity), "client_name", "linux-builder");
    type(lastRow(capacity), "capacity", "1");
    act(() => {
      fireEvent.submit(capacity);
    });
    await bench.settle();

    const envelopes = need(bench.container, "form[data-cfg-table='plugin-envelopes']");
    act(() => {
      fireEvent.click(need(envelopes, "[data-add-row]"));
    });
    type(lastRow(envelopes), "project", "tools");
    type(lastRow(envelopes), "permissions", "workspace_read, observe_board");
    act(() => {
      fireEvent.submit(envelopes);
    });
    await bench.settle();

    expect(bench.writes()).toEqual([
      {
        method: "PUT",
        path: "/api/cfg/harness-bindings",
        body: {
          items: [
            BINDING,
            { scope: "role", key: "official/implement", harness: "codex", model: "gpt-5", thinking: null, client_name: null },
          ],
        },
      },
      {
        method: "PUT",
        path: "/api/cfg/resource-capacity",
        body: {
          items: [
            { resource: "core:harness:claude", client_name: "workstation", capacity: 3 },
            { resource: "core:terminal-pty", client_name: "linux-builder", capacity: 1 },
          ],
        },
      },
      {
        method: "PUT",
        path: "/api/cfg/plugin-envelopes",
        body: { items: [{ project: "tools", permissions: ["workspace_read", "observe_board"] }] },
      },
    ]);
  });

  it("f_9_config_cfg_table_removes_rows_and_shows_the_server_refusal", async () => {
    const bench = await mountView(<CfgSection />, {
      ...ROUTES,
      "PUT /api/cfg/harness-bindings": reply(422, "CONFIG_INVALID", "harness nope is not in the catalog"),
    });
    const bindings = await tableWithRows(bench, "harness-bindings");
    act(() => {
      fireEvent.click(need(lastRow(bindings), "[data-remove-row]"));
    });
    expect(bindings.querySelectorAll("tr[data-cfg-row]")).toHaveLength(0);
    act(() => {
      fireEvent.submit(bindings);
    });
    await bench.settle();
    expect(bench.writes()).toEqual([{ method: "PUT", path: "/api/cfg/harness-bindings", body: { items: [] } }]);
    expect(need(bindings, "[role=alert]").getAttribute("data-code")).toBe("CONFIG_INVALID");
    expect(need(bindings, "[role=alert]").textContent).toContain("harness nope is not in the catalog");
  });

  it("f_9_config_cfg_table_refuses_a_capacity_that_is_not_a_whole_number", async () => {
    const bench = await mountView(<CfgSection />, ROUTES);
    const capacity = await tableWithRows(bench, "resource-capacity");
    type(lastRow(capacity), "capacity", "two");
    act(() => {
      fireEvent.submit(capacity);
    });
    await bench.settle();
    expect(bench.writes()).toEqual([]);
    expect(need(capacity, "[role=alert]").getAttribute("data-code")).toBe("TypeError");
  });
});
