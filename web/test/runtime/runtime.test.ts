import { describe, expect, it } from "vitest";
import { ReadonlyRejection } from "../../src/domain/errors.ts";
import { LanguagePreference, ThemePreference } from "../../src/domain/preferences.ts";
import { SHELL_BUILD_META, bootRuntime, createDeskRuntime } from "../../src/runtime/runtime.ts";
import { json } from "../support/http.ts";
import { createFakePlatform, settle } from "../support/platform.ts";

const touchesStateOrConfig = (path: string): boolean => path.startsWith("/api/state") || path.startsWith("/api/cfg");

describe("f_5_runtime", () => {
  it("f_5_readonly_runtime_uses_defaults_with_zero_state_and_config_requests", async () => {
    const fake = createFakePlatform({ meta: { [SHELL_BUILD_META]: "build-1" } });
    const runtime = createDeskRuntime(fake.platform, "readonly");
    runtime.start();
    fake.sockets.last().open();
    fake.sockets.last().receive({ t: "hello", shell_build: "build-1", access_mode: "readonly" });
    await settle();
    expect(runtime.pageBuild).toBe("build-1");
    expect(runtime.deskState.store(LanguagePreference).getState()).toEqual({ status: "ready", value: "zh", version: 0 });
    await expect(runtime.deskState.save(LanguagePreference, "en", 0)).rejects.toBeInstanceOf(ReadonlyRejection);
    await expect(runtime.deskState.save(ThemePreference, "default", 0)).rejects.toBeInstanceOf(ReadonlyRejection);
    await settle();
    expect(fake.http.paths().filter(touchesStateOrConfig)).toEqual([]);
    expect(fake.http.requests().filter((request) => request.method !== "GET")).toEqual([]);
    expect(fake.document.lang()).toBe("zh");
    expect(fake.document.title()).toBe("aiL");
    expect(fake.document.attributes()).toEqual({ "data-theme": "default" });
    runtime.stop();
  });

  it("f_5_control_runtime_applies_language_after_first_hello", async () => {
    const fake = createFakePlatform();
    fake.http.handle(() =>
      json(200, { entries: [{ object: "global", key: "language", value: "en", version: 2, updated_us: 1 }] }),
    );
    const runtime = createDeskRuntime(fake.platform, "control");
    runtime.start();
    await settle();
    expect(fake.http.paths()).toEqual([]);
    expect(fake.document.lang()).toBe("zh");
    fake.sockets.last().open();
    fake.sockets.last().receive({ t: "hello", shell_build: null, access_mode: "control" });
    await settle();
    expect(fake.http.paths().filter(touchesStateOrConfig).sort()).toEqual([
      "/api/state/shell?objects=global",
      "/api/state/shell?objects=layout",
    ]);
    expect(fake.document.lang()).toBe("en");
    runtime.stop();
  });

  it("f_5_boot_runtime_takes_access_mode_from_capabilities", async () => {
    const fake = createFakePlatform();
    fake.http.handle(() => json(200, { access_mode: "readonly" }));
    const runtime = await bootRuntime(fake.platform);
    expect(runtime.accessMode).toBe("readonly");
    expect(fake.http.paths()).toEqual(["/api/capabilities"]);
  });
});
