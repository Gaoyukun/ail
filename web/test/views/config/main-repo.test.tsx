import { act, fireEvent } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { MainRepoSection } from "../../../src/views/config/MainRepoSection.tsx";
import { clientOf } from "../fixtures.ts";
import { mountView } from "../desk.tsx";

const UNREGISTERED = Object.freeze({ name: null, client: null, remote: null, snapshot: null, rejected: null });

const REGISTERED = Object.freeze({
  name: "main",
  client: "workstation",
  remote: null,
  snapshot: { id: 2, received_at: 1_000, commits: { main: "abc123" }, files: [".ail/main.yaml"] },
  rejected: {
    id: 3,
    received_at: 2_000,
    commits: { main: "def456" },
    errors: [{ file: ".ail/main.yaml", key: "projects[1]", code: "UNKNOWN_PROJECT", message: "no project named ghost" }],
  },
});

const clients = () => ({
  items: [clientOf("linux-builder", { online: false, state: "offline" }), clientOf("workstation")],
});

const need = <T extends Element>(root: ParentNode, selector: string): T => {
  const found = root.querySelector<T>(selector);
  if (found === null) {
    throw new Error(`nothing matches ${selector}`);
  }
  return found;
};

describe("f_9_config_main_repo", () => {
  it("f_9_config_main_repo_registers_only_while_unregistered", async () => {
    const bench = await mountView(<MainRepoSection />, {
      "GET /api/main-repo": UNREGISTERED,
      "GET /api/clients": clients(),
      "PUT /api/main-repo": { client: "workstation", name: "main", remote: null },
    });
    const form = await bench.find("form[data-main-register]");
    await bench.find("select[data-field='client'] option");
    const client = need<HTMLSelectElement>(form, "select[data-field='client']");
    expect([...client.options].map((option) => option.value)).toEqual(["workstation"]);
    expect(need<HTMLButtonElement>(form, "button[data-register]").disabled).toBe(true);
    act(() => {
      fireEvent.change(need(form, "input[data-field='name']"), { target: { value: " main " } });
    });
    act(() => {
      fireEvent.submit(form);
    });
    await bench.settle();
    act(() => {
      fireEvent.change(need(form, "input[data-field='remote']"), { target: { value: "https://example.com/main.git" } });
    });
    act(() => {
      fireEvent.submit(form);
    });
    await bench.settle();
    expect(bench.writes()).toEqual([
      { method: "PUT", path: "/api/main-repo", body: { client: "workstation", name: "main" } },
      { method: "PUT", path: "/api/main-repo", body: { client: "workstation", name: "main", remote: "https://example.com/main.git" } },
    ]);
  });

  it("f_9_config_main_repo_shows_the_registration_and_the_last_rejection", async () => {
    const bench = await mountView(<MainRepoSection />, { "GET /api/main-repo": REGISTERED, "GET /api/clients": clients() });
    await bench.find("[data-main-repo='main']");
    expect(bench.container.querySelector("[data-main-register]")).toBeNull();
    expect(bench.container.querySelectorAll("[data-write]")).toHaveLength(0);
    const rejected = need(bench.container, "[role=alert][data-main-rejected='3']");
    expect(need(rejected, "tr[data-code]").getAttribute("data-code")).toBe("UNKNOWN_PROJECT");
    expect(rejected.textContent).toContain("no project named ghost");
  });

  it("f_9_config_main_repo_readonly_has_no_registration_form", async () => {
    const bench = await mountView(<MainRepoSection />, { "GET /api/main-repo": UNREGISTERED, "GET /api/clients": clients() }, "readonly");
    await bench.find("[data-main-repo='']");
    expect(bench.container.querySelectorAll("[data-write]")).toHaveLength(0);
  });
});
