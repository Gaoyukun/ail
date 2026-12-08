import { describe, expect, it } from "vitest";
import { DRAFTS_KEY, DRAFTS_LIMIT, createDrafts } from "../../src/domain/drafts.ts";
import type { DraftTarget } from "../../src/domain/drafts.ts";
import { ContractError } from "../../src/domain/errors.ts";
import { createFakePlatform, eventsOf } from "../support/platform.ts";

const session = (index: number): DraftTarget => `session:s-${index}`;

describe("f_5_drafts", () => {
  it("f_5_drafts_limit_evicts_least_recently_edited", () => {
    const fake = createFakePlatform();
    const drafts = createDrafts(fake.platform);
    for (let index = 0; index < DRAFTS_LIMIT; index += 1) {
      drafts.set(session(index), `text ${index}`);
      fake.clock.advance(1);
    }
    expect(drafts.store.getState().entries).toHaveLength(DRAFTS_LIMIT);
    drafts.set(session(0), "edited again");
    fake.clock.advance(1);
    drafts.set("router", "new draft");
    const targets = drafts.store.getState().entries.map((entry) => entry.target);
    expect(targets).toHaveLength(DRAFTS_LIMIT);
    expect(targets).not.toContain(session(1));
    expect(targets.slice(-2)).toEqual([session(0), "router"]);
    expect(drafts.text(session(0))).toBe("edited again");
    expect(drafts.text(session(1))).toBe("");
  });

  it("f_5_drafts_persist_reload_and_clear", () => {
    const fake = createFakePlatform();
    const drafts = createDrafts(fake.platform);
    drafts.set("router", "hello");
    drafts.set(session(1), "draft");
    const reloaded = createDrafts(fake.platform);
    expect(reloaded.text("router")).toBe("hello");
    expect(reloaded.text(session(1))).toBe("draft");
    reloaded.set("router", "");
    reloaded.remove(session(1));
    expect(fake.storage.entries()).toEqual({});
  });

  it("f_5_drafts_rejects_unknown_targets", () => {
    const fake = createFakePlatform();
    const drafts = createDrafts(fake.platform);
    expect(() => drafts.set("goal:g-1", "x")).toThrow();
    expect(() => drafts.set("report:r-1", "x")).toThrow();
    expect(() => drafts.set("report:r-1:0", "x")).toThrow();
    expect(fake.storage.entries()).toEqual({});
  });

  it("f_7_drafts_workflow_and_report_version_targets", () => {
    const fake = createFakePlatform();
    const drafts = createDrafts(fake.platform);
    drafts.set("workflow:w_3-1", "ask the node");
    drafts.set("report:r_1-1:2", "about version 2");
    const reloaded = createDrafts(fake.platform);
    expect(reloaded.text("workflow:w_3-1")).toBe("ask the node");
    expect(reloaded.text("report:r_1-1:2")).toBe("about version 2");
    expect(reloaded.text("report:r_1-1:1")).toBe("");
  });

  it("f_5_drafts_corrupt_storage_is_contract_error_and_logged", () => {
    for (const stored of ["{not json", JSON.stringify({ entries: [{ target: "router", text: "", updated_at: 1 }] })]) {
      const fake = createFakePlatform({ storage: { [DRAFTS_KEY]: stored } });
      expect(() => createDrafts(fake.platform)).toThrow(ContractError);
      expect(eventsOf(fake.logs(), "drafts.contract_violation")).toHaveLength(1);
    }
  });
});
