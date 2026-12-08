import { act, fireEvent } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import {
  ChatTabsPreference,
  ComposerItemsPreference,
  FoldPreference,
  HarnessAliasPreference,
  LanguagePreference,
  MessageFoldPreference,
  ThemePreference,
  TimePreference,
} from "../../../src/domain/preferences.ts";
import type { MountedPlugin } from "../../../src/runtime/plugins.ts";
import { PreferencesSection } from "../../../src/views/config/PreferencesSection.tsx";
import { preparePrefs } from "../../../src/views/config/prefs.ts";
import { mountView, reply } from "../desk.tsx";
import type { ViewBench } from "../desk.tsx";

const SAVED = Object.freeze({ version: 1, updated_us: 1 });

const CONFIG_TAB = "page:config";

const routes = () => ({
  "PUT /api/state/shell/global/language": SAVED,
  "PUT /api/state/shell/global/theme": SAVED,
  "PUT /api/state/shell/global/time": SAVED,
  "PUT /api/state/shell/global/message_fold": SAVED,
  "PUT /api/state/shell/global/chat_tabs": SAVED,
  "PUT /api/state/shell/global/composer_items": SAVED,
  "PUT /api/state/shell/global/fold": SAVED,
  "PUT /api/state/shell/global/harness_alias": SAVED,
});

const amber = (): MountedPlugin => ({
  id: "amber",
  name: "Amber",
  version: "1.0.0",
  build: "b1",
  baseUrl: "/plugins/amber/b1/",
  source: "prebuilt",
  storedAt: 1,
  styles: [],
  views: [],
  slots: [],
  themes: [{ id: "dusk", label: { zh: "黄昏", en: "Dusk" }, layout: "skin", stylesheet: "dusk.css", Root: null }],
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

const valueOf = (bench: ViewBench, key: string): unknown => {
  const written = bench.writes().find((sent) => sent.path === `/api/state/shell/global/${key}`);
  if (written === undefined) {
    throw new Error(`nothing was written to ${key}`);
  }
  return (written.body as { readonly value: unknown }).value;
};

const savebar = (bench: ViewBench): string | null => need(bench.container, "[data-preference-form] [data-savebar]").getAttribute("data-open");

describe("f_9_config_preferences", () => {
  it("f_9_config_preferences_appearance_applies_at_once_and_the_rest_saves_together", async () => {
    const bench = await mountView(<PreferencesSection tabId={CONFIG_TAB} />, routes());
    bench.step(() => bench.runtime.plugins.mount(amber()));
    await bench.find("[data-preference='language'] input[value='en']:not([disabled])");
    click(bench.container, "[data-preference='language'] input[value='en']");
    await bench.settle();
    expect(LanguagePreference.schema.parse(valueOf(bench, "language"))).toBe("en");
    const themes = [...bench.container.querySelectorAll<HTMLInputElement>("[data-preference='theme'] input")].map((input) => input.value);
    expect(themes).toEqual(["default", "amber/dusk"]);
    click(bench.container, "[data-preference='theme'] input[value='amber/dusk']");
    await bench.settle();
    expect(ThemePreference.schema.parse(valueOf(bench, "theme"))).toBe("amber/dusk");
    expect(bench.writes()).toHaveLength(2);

    const form = await bench.find("[data-preference-form]");
    expect(savebar(bench)).toBe("false");
    type(form, "input[data-field='zone']", "Asia/Shanghai");
    type(form, "input[data-field='date_format']", "yyyy-MM-dd HH:mm");
    type(form, "input[data-field='received']", "12");
    type(form, "input[data-field='chat_tabs']", "6");
    click(form, "[data-composer-item='thinking'] [data-move='up']");
    click(form, "[data-composer-item='id'] input[type='checkbox']");
    expect(need<HTMLInputElement>(form, "input[data-fold-kind='context_injection']").checked).toBe(true);
    click(form, "input[data-fold-kind='context_injection']");
    type(form, "[data-harness-alias='codex'] input", "CX");
    expect(savebar(bench)).toBe("true");
    expect(bench.writes()).toHaveLength(2);

    act(() => {
      fireEvent.submit(form);
    });
    await bench.settle();
    expect(bench.writes().slice(2).map((sent) => sent.path)).toEqual([
      "/api/state/shell/global/time",
      "/api/state/shell/global/message_fold",
      "/api/state/shell/global/chat_tabs",
      "/api/state/shell/global/composer_items",
      "/api/state/shell/global/fold",
      "/api/state/shell/global/harness_alias",
    ]);
    expect(TimePreference.schema.parse(valueOf(bench, "time"))).toEqual({ zone: "Asia/Shanghai", date_format: "yyyy-MM-dd HH:mm" });
    expect(MessageFoldPreference.schema.parse(valueOf(bench, "message_fold"))).toEqual({ received: 12, sent: 20 });
    expect(ChatTabsPreference.schema.parse(valueOf(bench, "chat_tabs"))).toBe(6);
    expect(ComposerItemsPreference.schema.parse(valueOf(bench, "composer_items")).map((item) => `${item.id}:${item.visible}`)).toEqual([
      "thinking:true",
      "model:true",
      "speed:true",
      "cwd:true",
      "role:true",
      "host:true",
      "id:false",
    ]);
    expect(FoldPreference.schema.parse(valueOf(bench, "fold"))).toEqual({ context_injection: false });
    expect(HarnessAliasPreference.schema.parse(valueOf(bench, "harness_alias"))).toEqual({ ...HarnessAliasPreference.initial, codex: "CX" });
    expect(savebar(bench)).toBe("false");
  });

  it("f_9_config_harness_alias_table_lists_every_harness_and_saves_what_is_typed", async () => {
    const bench = await mountView(<PreferencesSection tabId={CONFIG_TAB} />, {
      ...routes(),
      "GET /api/state/shell": {
        entries: [{ object: "global", key: "harness_alias", value: { codex: "x", "script-engine": "se" }, version: 2, updated_us: 1 }],
      },
    });
    const form = await bench.find("[data-preference-form]");
    const fields = () =>
      [...form.querySelectorAll<HTMLInputElement>("[data-harness-alias] input")].map((input) => [
        input.closest("[data-harness-alias]")?.getAttribute("data-harness-alias"),
        input.value,
        input.placeholder,
      ]);
    expect(fields()).toEqual([
      ["codex", "x", "codex"],
      ["claude", "", "claude"],
      ["antigravity", "", "antigravity"],
      ["devin", "", "devin"],
      ["dsh", "", "dsh"],
      ["pi", "", "pi"],
      ["script-engine", "se", "script-engine"],
    ]);
    expect(need<HTMLInputElement>(form, "[data-harness-alias='codex'] input").maxLength).toBe(16);
    expect(need(form, "[data-harness-alias='claude'] input").getAttribute("aria-label")).toBe("claude 的别名");

    type(form, "[data-harness-alias='codex'] input", " ");
    type(form, "[data-harness-alias='claude'] input", " cc2 ");
    act(() => {
      fireEvent.submit(form);
    });
    await bench.settle();
    expect(bench.writes()).toEqual([
      { method: "PUT", path: "/api/state/shell/global/harness_alias", body: { value: { claude: "cc2", "script-engine": "se" }, if_version: 2 } },
    ]);
    expect(savebar(bench)).toBe("false");
  });

  it("f_9_config_preferences_refuse_bad_values_and_undo_drops_every_change", async () => {
    expect(preparePrefs({ time: { zone: "Mars/Base", format: "yyyy" } }, 2)).toEqual({ problem: "zone" });
    expect(preparePrefs({ time: { zone: "", format: "hello" } }, 2)).toEqual({ problem: "format" });
    expect(preparePrefs({ message_fold: { received: "0", sent: "3" } }, 2)).toEqual({ problem: "lines" });
    expect(preparePrefs({ chat_tabs: "1" }, 2)).toEqual({ problem: "chat_tabs" });
    expect(preparePrefs({ time: { zone: " ", format: " yy-MM-dd " }, chat_tabs: "3" }, 2)).toEqual({
      values: { time: { zone: null, date_format: "yy-MM-dd" }, chat_tabs: 3 },
    });

    const bench = await mountView(<PreferencesSection tabId={CONFIG_TAB} />, routes());
    const form = await bench.find("[data-preference-form]");
    type(form, "input[data-field='chat_tabs']", "1");
    expect(need(form, "[data-preference-problem]").getAttribute("data-preference-problem")).toBe("chat_tabs");
    expect(need<HTMLButtonElement>(form, "button[data-save]").disabled).toBe(true);
    act(() => {
      fireEvent.submit(form);
    });
    await bench.settle();
    expect(bench.writes()).toEqual([]);
    click(form, "button[data-undo]");
    expect(need<HTMLInputElement>(form, "input[data-field='chat_tabs']").value).toBe("4");
    expect(savebar(bench)).toBe("false");
    expect(form.querySelector("[data-preference-problem]")).toBeNull();
  });

  it("f_9_config_preference_conflict_shows_the_server_value_and_does_not_overwrite", async () => {
    let puts = 0;
    const bench = await mountView(<PreferencesSection tabId={CONFIG_TAB} />, {
      ...routes(),
      "PUT /api/state/shell/global/language": () => {
        puts += 1;
        return puts === 1 ? reply(409, "STATE_CONFLICT", "if_version 0 is stale") : { version: 4, updated_us: 2 };
      },
      "GET /api/state/shell/global/language": { value: "zh", version: 3, updated_us: 1 },
    });
    await bench.find("[data-preference='language'] input[value='en']:not([disabled])");
    click(bench.container, "[data-preference='language'] input[value='en']");
    await bench.settle();
    const page = bench.container.ownerDocument;
    const conflict = need(page, "[data-preference-conflict='language']");
    expect(need(conflict, "[data-conflict-server]").textContent).toBe('"zh"');
    expect(need(conflict, "[data-conflict-mine]").textContent).toBe('"en"');
    expect(bench.writes()).toEqual([{ method: "PUT", path: "/api/state/shell/global/language", body: { value: "en", if_version: 0 } }]);

    const confirm = [...page.querySelectorAll<HTMLButtonElement>("[role=dialog] button")].find((button) => button.dataset["variant"] === "primary");
    if (confirm === undefined) {
      throw new Error("the conflict dialog has no confirm button");
    }
    act(() => {
      fireEvent.click(confirm);
    });
    await bench.settle();
    expect(bench.writes().at(-1)).toEqual({ method: "PUT", path: "/api/state/shell/global/language", body: { value: "en", if_version: 3 } });
    expect(page.querySelector("[data-preference-conflict]")).toBeNull();
  });

  it("f_9_config_preference_conflict_dialog_closes_when_the_tab_is_hidden", async () => {
    const bench = await mountView(<PreferencesSection tabId={CONFIG_TAB} />, {
      ...routes(),
      "PUT /api/state/shell/global/language": reply(409, "STATE_CONFLICT", "if_version 0 is stale"),
      "GET /api/state/shell/global/language": { value: "zh", version: 3, updated_us: 1 },
    });
    bench.step(() => bench.runtime.workspace.open({ view: "config" }));
    await bench.find("[data-preference='language'] input[value='en']:not([disabled])");
    click(bench.container, "[data-preference='language'] input[value='en']");
    await bench.settle();
    const page = bench.container.ownerDocument;
    expect(page.querySelector("[data-preference-conflict='language']")).not.toBeNull();

    bench.step(() => bench.runtime.workspace.open({ view: "journal" }));
    expect(page.querySelector("[data-preference-conflict]")).toBeNull();
    expect(page.querySelector("[role=dialog]")).toBeNull();
    bench.step(() => bench.runtime.workspace.open({ view: "config" }));
    expect(page.querySelector("[data-preference-conflict]")).toBeNull();
    expect(bench.writes()).toHaveLength(1);
  });
});
