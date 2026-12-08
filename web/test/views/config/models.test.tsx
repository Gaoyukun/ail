import { act, fireEvent } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { ModelAliasPreference } from "../../../src/domain/preferences.ts";
import { ModelsSection } from "../../../src/views/config/ModelsSection.tsx";
import { mountView } from "../desk.tsx";
import type { ViewBench } from "../desk.tsx";

const TAB = '["config"]';

const V0_1_1_RC_DEFAULTS = Object.freeze({
  opus: "op-5.5",
  "claude-opus-5-5": "op-5.5",
  "claude-opus-5-5-medium": "op-5.5",
  "opencode/claude-opus-5-5": "op-5.5",
  "gpt-6.2-sol": "sol-6.2",
  "gpt-6-2-sol-medium": "sol-6.2",
  "openai/gpt-6.2-sol": "sol-6.2",
  "opencode/gpt-6.2-sol": "sol-6.2",
  "gpt-6.2-astra": "astra-6.2",
  "gpt-6-2-astra-medium": "astra-6.2",
  "openai/gpt-6.2-astra": "astra-6.2",
  "opencode/gpt-6.2-astra": "astra-6.2",
  "gemini-4-neon": "neon",
  "gemini-4-neon-high": "neon",
  "opencode/gemini-4-neon": "neon",
  "gemini-4-carbon": "carbon",
  "gemini-4-carbon-medium": "carbon",
  "opencode/gemini-4-carbon": "carbon",
});

const DEFAULT_ROWS = Object.freeze([
  ["gpt-6-2-astra-medium", "astra-6.2"],
  ["gpt-6.2-astra", "astra-6.2"],
  ["openai/gpt-6.2-astra", "astra-6.2"],
  ["opencode/gpt-6.2-astra", "astra-6.2"],
  ["gemini-4-carbon", "carbon"],
  ["gemini-4-carbon-medium", "carbon"],
  ["opencode/gemini-4-carbon", "carbon"],
  ["gemini-4-neon", "neon"],
  ["gemini-4-neon-high", "neon"],
  ["opencode/gemini-4-neon", "neon"],
  ["claude-opus-5-5", "op-5.5"],
  ["claude-opus-5-5-medium", "op-5.5"],
  ["opencode/claude-opus-5-5", "op-5.5"],
  ["opus", "op-5.5"],
  ["gpt-6-2-sol-medium", "sol-6.2"],
  ["gpt-6.2-sol", "sol-6.2"],
  ["openai/gpt-6.2-sol", "sol-6.2"],
  ["opencode/gpt-6.2-sol", "sol-6.2"],
]);

const routes = () => ({
  "GET /api/state/shell": {
    entries: [
      {
        object: "global",
        key: "model_alias",
        value: { "zeta-opus": "opus", "gpt-5-codex": "gpt", "claude-opus-4-1": "opus" },
        version: 5,
        updated_us: 1,
      },
    ],
  },
  "PUT /api/state/shell/global/model_alias": { version: 6, updated_us: 2 },
});

const need = <T extends Element>(root: ParentNode, selector: string): T => {
  const found = root.querySelector<T>(selector);
  if (found === null) {
    throw new Error(`nothing matches ${selector}`);
  }
  return found;
};

const click = (root: ParentNode, selector: string): void => {
  act(() => {
    fireEvent.click(need(root, selector));
  });
};

const type = (root: ParentNode, selector: string, value: string): void => {
  act(() => {
    fireEvent.change(need(root, selector), { target: { value } });
  });
};

const rows = (form: Element): string[][] =>
  [...form.querySelectorAll("tr[data-alias-row]")].map((row) =>
    [...row.querySelectorAll<HTMLInputElement>("input")].map((input) => input.value),
  );

const savebar = (form: Element): string | null => need(form, "[data-savebar]").getAttribute("data-open");

const submit = async (bench: ViewBench, form: Element): Promise<void> => {
  act(() => {
    fireEvent.submit(form);
  });
  await bench.settle();
};

const confirmButton = (bench: ViewBench): HTMLButtonElement => {
  const button = [...bench.container.ownerDocument.querySelectorAll<HTMLButtonElement>("[role=dialog] button")].find(
    (item) => item.dataset["variant"] === "primary",
  );
  if (button === undefined) {
    throw new Error("the dialog has no confirm button");
  }
  return button;
};

describe("f_9_config_models", () => {
  it("f_9_config_model_alias_defaults_are_the_v0_1_1_rc_table", () => {
    expect(ModelAliasPreference.initial).toEqual(V0_1_1_RC_DEFAULTS);
    expect(Object.keys(ModelAliasPreference.initial)).toHaveLength(18);
  });

  it("f_9_config_model_alias_unsaved_or_saved_as_the_defaults_shows_the_note_and_no_reset", async () => {
    const unsaved = await mountView(<ModelsSection tabId={TAB} />, {});
    const form = await unsaved.find("form[data-model-aliases]");
    expect(need(form, "[data-model-alias-defaults]").textContent).toBe("还没存过别名表，下面是默认表；保存后存进 Desk。");
    expect(form.querySelector("[data-reset-defaults]")).toBeNull();
    expect(rows(form)).toEqual(DEFAULT_ROWS);

    const reversed = Object.fromEntries(Object.entries(V0_1_1_RC_DEFAULTS).reverse());
    const same = await mountView(<ModelsSection tabId={TAB} />, {
      "GET /api/state/shell": { entries: [{ object: "global", key: "model_alias", value: reversed, version: 3, updated_us: 1 }] },
    });
    const sameForm = await same.find("form[data-model-aliases]");
    expect(sameForm.querySelector("[data-model-alias-defaults]")).not.toBeNull();
    expect(sameForm.querySelector("[data-reset-defaults]")).toBeNull();
    expect(rows(sameForm)).toEqual(DEFAULT_ROWS);
  });

  it("f_9_config_model_alias_reset_asks_then_writes_the_defaults_back", async () => {
    const bench = await mountView(<ModelsSection tabId={TAB} />, routes());
    const form = await bench.find("form[data-model-aliases]");
    expect(form.querySelector("[data-model-alias-defaults]")).toBeNull();
    click(form, "[data-reset-defaults]");
    expect(bench.writes()).toEqual([]);
    act(() => {
      fireEvent.click(confirmButton(bench));
    });
    await bench.settle();
    expect(bench.writes()).toEqual([{ method: "PUT", path: "/api/state/shell/global/model_alias", body: { value: V0_1_1_RC_DEFAULTS, if_version: 5 } }]);
  });

  it("f_9_config_model_alias_table_reads_the_saved_table_by_alias_then_id_and_saves_the_edited_one", async () => {
    const bench = await mountView(<ModelsSection tabId={TAB} />, routes());
    const form = await bench.find("form[data-model-aliases]");
    expect(need(bench.container, "[data-config-section='models'] h3").textContent).toBe("模型");
    expect([...form.querySelectorAll("thead th")].map((th) => th.textContent)).toEqual(["模型 id", "别名", ""]);
    expect(rows(form)).toEqual([
      ["gpt-5-codex", "gpt"],
      ["claude-opus-4-1", "opus"],
      ["zeta-opus", "opus"],
    ]);
    expect(need<HTMLInputElement>(form, "tr[data-alias-row='gpt-5-codex'] input[data-field='alias']").maxLength).toBe(16);
    expect(savebar(form)).toBe("false");

    click(form, "tr[data-alias-row='gpt-5-codex'] [data-remove-row]");
    click(form, "[data-add-row]");
    type(form, "tr[data-alias-row]:last-child input[data-field='key']", " gemini-2.5-pro ");
    type(form, "tr[data-alias-row]:last-child input[data-field='alias']", "gemini");
    expect(rows(form)).toEqual([
      ["claude-opus-4-1", "opus"],
      ["zeta-opus", "opus"],
      [" gemini-2.5-pro ", "gemini"],
    ]);
    expect(savebar(form)).toBe("true");
    await submit(bench, form);
    expect(bench.writes()).toEqual([
      {
        method: "PUT",
        path: "/api/state/shell/global/model_alias",
        body: { value: { "claude-opus-4-1": "opus", "zeta-opus": "opus", "gemini-2.5-pro": "gemini" }, if_version: 5 },
      },
    ]);
    expect(savebar(form)).toBe("false");
  });

  it("f_9_config_model_alias_table_refuses_blank_and_repeated_ids_and_undo_drops_the_edits", async () => {
    const bench = await mountView(<ModelsSection tabId={TAB} />, routes());
    const form = await bench.find("form[data-model-aliases]");
    click(form, "[data-add-row]");
    expect(need(form, "[data-model-alias-problem]").getAttribute("data-model-alias-problem")).toBe("blank");
    expect(need<HTMLButtonElement>(form, "button[data-save]").disabled).toBe(true);
    type(form, "tr[data-alias-row]:last-child input[data-field='key']", "gpt-5-codex");
    type(form, "tr[data-alias-row]:last-child input[data-field='alias']", "codex");
    expect(need(form, "[data-model-alias-problem]").getAttribute("data-model-alias-problem")).toBe("duplicate");
    await submit(bench, form);
    expect(bench.writes()).toEqual([]);

    click(form, "button[data-undo]");
    expect(rows(form)).toEqual([
      ["gpt-5-codex", "gpt"],
      ["claude-opus-4-1", "opus"],
      ["zeta-opus", "opus"],
    ]);
    expect(form.querySelector("[data-model-alias-problem]")).toBeNull();
    click(form, "tr[data-alias-row='claude-opus-4-1'] [data-remove-row]");
    click(form, "tr[data-alias-row='gpt-5-codex'] [data-remove-row]");
    click(form, "tr[data-alias-row='zeta-opus'] [data-remove-row]");
    expect(form.textContent).toContain("表里没有别名：页面上的模型都照原来写。");
    await submit(bench, form);
    expect(bench.writes()).toEqual([{ method: "PUT", path: "/api/state/shell/global/model_alias", body: { value: {}, if_version: 5 } }]);
  });
});
