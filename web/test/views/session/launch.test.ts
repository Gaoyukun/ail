import { describe, expect, it } from "vitest";
import { z } from "zod";
import {
  USER_PERMISSIONS,
  childPath,
  directoryNames,
  harnessChoices,
  listingNote,
  machineSet,
  parentPath,
  sessionCreateBody,
} from "../../../src/views/session/launch.ts";
import type { LaunchForm } from "../../../src/views/session/launch.ts";
import { readContract } from "../../support/contracts.ts";

const Matrix = z.looseObject({
  columns: z.array(z.string()),
  matrix: z.record(z.string(), z.array(z.enum(["allow", "forbid"]))),
});

const CLIENTS = [
  { name: "workstation", home: "/home/user" },
  { name: "builder", home: "/srv/build" },
  { name: "laptop", home: "C:\\Users\\user" },
  { name: "kiosk", home: null },
] as const;

const form = (overrides: Partial<LaunchForm> = {}): LaunchForm => ({
  client: "workstation",
  harness: "mock",
  settings: { mode: "", model: "", thinking: "" },
  place: { kind: "none" },
  machines: [],
  ...overrides,
});

describe("f_9_session_launch", () => {
  it("f_9_launch_permissions_are_every_allow_in_the_user_column", () => {
    const contract = readContract("engine/permission-matrix.yaml", Matrix);
    const column = contract.columns.indexOf("user");
    const allowed = Object.entries(contract.matrix)
      .filter(([, cells]) => cells[column] === "allow")
      .map(([permission]) => permission);
    expect(column).toBeGreaterThanOrEqual(0);
    expect([...USER_PERMISSIONS].sort()).toEqual(allowed.sort());
    expect(sessionCreateBody(form(), CLIENTS).permissions).toEqual([...USER_PERMISSIONS]);
  });

  it("f_9_launch_body_without_a_folder_sends_homes_and_optional_fields_only_when_set", () => {
    expect(sessionCreateBody(form({ machines: ["builder", "workstation"] }), CLIENTS)).toEqual({
      client: "workstation",
      harness: "mock",
      permissions: [...USER_PERMISSIONS],
      machines: [{ name: "builder", cwd: "/srv/build" }],
    });
    expect(
      sessionCreateBody(
        form({ settings: { mode: " plan ", model: "", thinking: "high" }, place: { kind: "project", project: "app" } }),
        CLIENTS,
      ),
    ).toEqual({
      client: "workstation",
      harness: "mock",
      permissions: [...USER_PERMISSIONS],
      project: "app",
      settings: { mode: "plan", thinking: "high" },
      machines: [],
    });
  });

  it("f_9_launch_body_with_the_folder_on_the_chosen_client_sets_cwd", () => {
    const body = sessionCreateBody(
      form({ place: { kind: "folder", folder: { client: "workstation", path: "/home/user/app" } }, machines: ["laptop"] }),
      CLIENTS,
    );
    expect(body).toMatchObject({ cwd: "/home/user/app", machines: [{ name: "laptop", cwd: "C:\\Users\\user" }] });
    expect(body).not.toHaveProperty("project");
  });

  it("f_9_launch_body_with_the_folder_on_another_machine_adds_that_machine_with_the_folder", () => {
    const folderForm = form({ place: { kind: "folder", folder: { client: "builder", path: "/srv/data" } }, machines: ["laptop"] });
    expect(machineSet(folderForm)).toEqual(["laptop", "builder"]);
    const body = sessionCreateBody(folderForm, CLIENTS);
    expect(body).not.toHaveProperty("cwd");
    expect(body.machines).toEqual([
      { name: "laptop", cwd: "C:\\Users\\user" },
      { name: "builder", cwd: "/srv/data" },
    ]);
    expect(sessionCreateBody(form({ place: { kind: "folder", folder: { client: "kiosk", path: "/opt" } } }), CLIENTS).machines).toEqual([
      { name: "kiosk", cwd: "/opt" },
    ]);
    expect(() => sessionCreateBody(form({ machines: ["kiosk"] }), CLIENTS)).toThrow(/kiosk reports no home/);
  });

  it("f_9_launch_harness_choices_are_catalog_installed_and_not_turned_off", () => {
    const client = { harnesses: [{ name: "claude", version: "1" }, { name: "mock", version: "1" }, { name: "codex", version: "1" }] };
    const catalog = [{ name: "codex" }, { name: "claude" }, { name: "gemini" }, { name: "mock" }];
    expect(harnessChoices(client, catalog, {})).toEqual(["codex", "claude", "mock"]);
    expect(harnessChoices(client, catalog, { claude: false, mock: true })).toEqual(["codex", "mock"]);
    expect(harnessChoices(undefined, catalog, {})).toEqual([]);
  });

  it("f_9_launch_folder_listing_reads_view_output_and_walks_paths", () => {
    const listing = "src/\ndocs/\nREADME.md\nCargo.toml\n\n(Complete: 4 entries.)";
    expect(directoryNames(listing)).toEqual(["src", "docs"]);
    expect(listingNote(listing)).toBeNull();
    expect(listingNote("a/\n(Partial: 1 of 9 entries. Continue with offset=2.)")).toMatch(/^\(Partial/);
    expect(childPath("/home/user", "src")).toBe("/home/user/src");
    expect(childPath("/", "home")).toBe("/home");
    expect(childPath("C:\\Users\\user", "src")).toBe("C:\\Users\\user\\src");
    expect(parentPath("/home/user/src")).toBe("/home/user");
    expect(parentPath("/home")).toBe("/");
    expect(parentPath("/")).toBe("/");
    expect(parentPath("C:\\Users\\user\\src")).toBe("C:\\Users\\user");
  });
});
