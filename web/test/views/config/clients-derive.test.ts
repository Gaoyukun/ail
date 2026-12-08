import { describe, expect, it } from "vitest";
import { canRemove, canSwitch, clientFacts, matchingArtifacts, uploadInput } from "../../../src/views/config/clients.ts";
import { artifactOf, clientOf } from "../fixtures.ts";

const SWITCH = Object.freeze({ id: 7, from_version: "0.2.0", to_version: "0.2.1", phase: "draining", started_at: 1 } as const);

describe("f_9_clients_derive", () => {
  it("f_9_clients_facts_follow_state_switch_and_capabilities", () => {
    expect(clientFacts(clientOf("a", { capabilities: ["pty", "jobs", "fs"] }))).toEqual({
      status: "online",
      online: true,
      switching: null,
      capabilities: ["fs", "jobs", "pty"],
    });
    expect(clientFacts(clientOf("b", { online: false, state: "offline", capabilities: [] }))).toEqual({
      status: "offline",
      online: false,
      switching: null,
      capabilities: [],
    });
    expect(clientFacts(clientOf("c", { online: false, state: "switching", active_switch: SWITCH }))).toMatchObject({
      status: "switching",
      online: false,
      switching: "draining",
    });
  });

  it("f_9_clients_enablement_mirrors_visible_preconditions", () => {
    expect(canSwitch(clientOf("a"))).toBe(true);
    expect(canSwitch(clientOf("b", { online: false, state: "offline" }))).toBe(false);
    expect(canSwitch(clientOf("c", { state: "switching", active_switch: SWITCH }))).toBe(false);
    expect(canRemove(clientOf("a"))).toBe(true);
    expect(canRemove(clientOf("b", { online: false, state: "offline" }))).toBe(true);
    expect(canRemove(clientOf("d", { online: false, state: "left" }))).toBe(false);
  });

  it("f_9_clients_switch_lists_only_artifacts_for_the_client_platform", () => {
    const artifacts = [
      artifactOf("old", { uploaded_at: 1 }),
      artifactOf("windows", { os: "windows" }),
      artifactOf("arm", { arch: "aarch64" }),
      artifactOf("new", { uploaded_at: 9 }),
    ];
    expect(matchingArtifacts(artifacts, clientOf("a")).map((artifact) => artifact.sha256)).toEqual(["new", "old"]);
    expect(matchingArtifacts(artifacts, clientOf("w", { os: "windows" })).map((artifact) => artifact.sha256)).toEqual(["windows"]);
  });

  it("f_9_clients_upload_needs_a_file_and_the_three_query_parameters", () => {
    const file = new Blob(["fake"]);
    expect(uploadInput({ file: null, version: "0.2.1", os: "linux", arch: "x86_64" })).toBeNull();
    expect(uploadInput({ file, version: " ", os: "linux", arch: "x86_64" })).toBeNull();
    expect(uploadInput({ file, version: " 0.2.1 ", os: "linux", arch: "x86_64" })).toEqual({
      params: {},
      query: { version: "0.2.1", os: "linux", arch: "x86_64" },
      body: file,
    });
  });
});
