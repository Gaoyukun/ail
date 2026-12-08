import { act, cleanup, render } from "@testing-library/react";
import { StrictMode } from "react";
import type { ReactNode } from "react";
import { onTestFinished } from "vitest";
import type { JsonValue } from "../../src/domain/desk-state.ts";
import { BATCH_WINDOW_MS } from "../../src/domain/invalidation.ts";
import type { AccessMode, ViewTarget } from "../../src/domain/model.ts";
import { placeOf } from "../../src/domain/navigation.ts";
import type { HttpRequest, HttpResponse } from "../../src/domain/ports.ts";
import { createPluginHost } from "../../src/plugins/host.ts";
import { PLUGIN_AREA } from "../../src/plugins/tab.tsx";
import { DeskRuntimeProvider, useWorkspaceState } from "../../src/runtime/react.tsx";
import { createDeskRuntime } from "../../src/runtime/runtime.ts";
import type { DeskRuntime } from "../../src/runtime/runtime.ts";
import { RegistryContext } from "../../src/shell/registry.tsx";
import { Shell } from "../../src/shell/Shell.tsx";
import { Framed } from "../../src/shell/Center.tsx";
import { Page } from "../../src/shell/Page.tsx";
import { createRegistry } from "../../src/ui/contributions.ts";
import type { Registry } from "../../src/ui/contributions.ts";
import { area as configArea } from "../../src/views/config/index.ts";
import { json } from "./http.ts";
import type { RawManifest } from "./manifest.ts";
import { createFakePlatform, settle } from "./platform.ts";
import type { FakePlatform, FakeStylesheet } from "./platform.ts";

export const BUILD = "0123456789ab";
export const NEW_BUILD = "ba9876543210";

export interface PluginBuild {
  readonly id: string;
  readonly build: string;
  readonly manifest: RawManifest;
  readonly load?: () => unknown;
}

export const baseUrlOf = (id: string, build: string): string => `/plugins/${id}/${build}/`;

interface StoredState {
  readonly value: JsonValue;
  readonly version: number;
}

export type WriteFailure = { readonly status: number; readonly code: string } | "network";

export interface FakeDesk {
  readonly plugins: PluginBuild[];
  readonly state: Map<string, StoredState>;
  writeFailure: WriteFailure | null;
}

const deskError = (status: number, code: string, message: string): HttpResponse => json(status, { code, message });

const serveState = (desk: FakeDesk, request: HttpRequest, url: URL): HttpResponse => {
  const parts = url.pathname.split("/").slice(3).map(decodeURIComponent);
  const [namespace = "", object = "", key = ""] = parts;
  if (parts.length === 1 && request.method === "GET") {
    const objects = url.searchParams.get("objects") ?? "";
    const prefix = `${namespace}/${objects}/`;
    const entries = [...desk.state]
      .filter(([address]) => address.startsWith(prefix))
      .map(([address, stored]) => ({
        object: objects,
        key: address.slice(prefix.length),
        value: stored.value,
        version: stored.version,
        updated_us: 1,
      }));
    return json(200, { entries });
  }
  const address = `${namespace}/${object}/${key}`;
  const current = desk.state.get(address);
  if (parts.length === 3 && request.method === "GET") {
    return json(200, { value: current?.value ?? null, version: current?.version ?? 0, updated_us: current === undefined ? null : 1 });
  }
  if (parts.length === 3 && request.method === "PUT" && typeof request.body === "string") {
    const failure = desk.writeFailure;
    if (failure === "network") {
      throw new TypeError("Failed to fetch");
    }
    if (failure !== null) {
      return deskError(failure.status, failure.code, `the fake desk refuses to write ${address}`);
    }
    const body = JSON.parse(request.body) as { readonly value: JsonValue; readonly if_version?: number };
    const version = current?.version ?? 0;
    if (body.if_version !== undefined && body.if_version !== version) {
      return deskError(409, "STATE_CONFLICT", `${address} is at version ${version}, not ${body.if_version}`);
    }
    desk.state.set(address, { value: body.value, version: version + 1 });
    return json(200, { version: version + 1, updated_us: 1 });
  }
  return deskError(404, "NOT_FOUND", `the fake desk has no ${request.method} ${request.path}`);
};

const serveDesk =
  (desk: FakeDesk) =>
  (request: HttpRequest): HttpResponse => {
    const url = new URL(request.path, "http://desk.test");
    if (url.pathname === "/api/ui/plugins" && request.method === "GET") {
      return json(200, {
        shell_build: null,
        plugins: desk.plugins.map((item) => ({
          id: item.id,
          build: item.build,
          base_url: baseUrlOf(item.id, item.build),
          source: "prebuilt",
          stored_at: 1_765_000_000_000,
          manifest: item.manifest,
        })),
      });
    }
    if (url.pathname.startsWith("/api/state/")) {
      return serveState(desk, request, url);
    }
    return deskError(404, "NOT_FOUND", `the fake desk has no ${request.method} ${request.path}`);
  };

export type PluginUi = "tabs" | "shell";

export interface PluginBenchOptions {
  readonly accessMode?: AccessMode;
  readonly plugins: readonly PluginBuild[];
  readonly state?: Readonly<Record<string, JsonValue>>;
  readonly ui?: PluginUi;
}

export interface PluginBench {
  readonly fake: FakePlatform;
  readonly runtime: DeskRuntime;
  readonly desk: FakeDesk;
  readonly container: HTMLElement;
  readonly step: (change: () => void) => void;
  readonly settle: () => Promise<void>;
  readonly push: (frame: unknown) => Promise<void>;
  readonly setPlugins: (plugins: readonly PluginBuild[]) => Promise<void>;
  readonly writeState: (address: string, value: JsonValue) => Promise<void>;
  readonly open: (target: ViewTarget) => void;
  readonly tab: (target: ViewTarget) => HTMLElement | null;
  readonly sheets: (pluginId: string, kind: "plugin" | "theme") => string[];
  readonly lastSheet: () => FakeStylesheet | undefined;
}

const Providers = ({ runtime, children }: { readonly runtime: DeskRuntime; readonly children: ReactNode }) => (
  <StrictMode>
    <DeskRuntimeProvider runtime={runtime}>{children}</DeskRuntimeProvider>
  </StrictMode>
);

const define = (fake: FakePlatform, item: PluginBuild): void => {
  if (item.load !== undefined && typeof item.manifest["entry"] === "string") {
    fake.modules.define(`${baseUrlOf(item.id, item.build)}${item.manifest["entry"]}`, item.load);
  }
};

const TabFrames = ({ registry }: { readonly registry: Registry }) => {
  const tabs = useWorkspaceState((state) => state.tabs);
  const page = useWorkspaceState((state) => state.page);
  return (
    <RegistryContext value={registry}>
      {tabs.map((classId) => (
        <Framed key={classId} classId={classId} alone={false} />
      ))}
      {page === null ? null : <Page page={page} alone={false} />}
    </RegistryContext>
  );
};

export const pluginBench = async (options: PluginBenchOptions): Promise<PluginBench> => {
  const accessMode = options.accessMode ?? "control";
  const fake = createFakePlatform();
  const desk: FakeDesk = {
    plugins: [...options.plugins],
    state: new Map(Object.entries(options.state ?? {}).map(([address, value]) => [address, { value, version: 1 }])),
    writeFailure: null,
  };
  for (const item of desk.plugins) {
    define(fake, item);
  }
  fake.http.handle(serveDesk(desk));
  const runtime = createDeskRuntime(fake.platform, accessMode);
  runtime.start();
  const host = createPluginHost(runtime, fake.platform);
  host.start();
  const registry = createRegistry([configArea, PLUGIN_AREA]);
  const ui = options.ui ?? "tabs";
  const step = (change: () => void): void => {
    act(change);
  };
  const settleAll = async (): Promise<void> => {
    await act(async () => {
      await settle();
    });
  };
  const push = async (frame: unknown): Promise<void> => {
    step(() => {
      fake.sockets.last().receive(frame);
    });
    step(() => {
      fake.clock.advance(BATCH_WINDOW_MS);
    });
    await settleAll();
  };
  step(() => {
    runtime.workspace.open({ view: "config" });
  });
  const { container } = render(
    <Providers runtime={runtime}>
      {ui === "shell" ? <Shell registry={registry} /> : <TabFrames registry={registry} />}
    </Providers>,
    { onCaughtError: () => undefined },
  );
  onTestFinished(() => {
    cleanup();
    host.stop();
    runtime.stop();
  });
  step(() => {
    fake.sockets.last().open();
    fake.sockets.last().receive({ t: "hello", shell_build: "build-1", access_mode: accessMode });
  });
  await settleAll();
  return {
    fake,
    runtime,
    desk,
    container,
    step,
    settle: settleAll,
    push,
    setPlugins: async (plugins) => {
      desk.plugins.splice(0, desk.plugins.length, ...plugins);
      for (const item of plugins) {
        define(fake, item);
      }
      await push({ t: "changed", kind: "ui", id: null });
    },
    writeState: async (address, value) => {
      const current = desk.state.get(address);
      desk.state.set(address, { value, version: (current?.version ?? 0) + 1 });
      await push({ t: "changed", kind: "desk_state", id: address });
    },
    open: (target) => {
      step(() => {
        runtime.workspace.open(target);
      });
    },
    tab: (target) => {
      const place = placeOf(target, null);
      return container.querySelector<HTMLElement>(place.kind === "page" ? `[data-page='${place.id}']` : `[data-class='${place.id}']`);
    },
    sheets: (pluginId, kind) =>
      fake.document
        .stylesheets()
        .filter(
          (sheet) =>
            sheet.attributes["data-ail-plugin"] === pluginId && ("data-ail-theme" in sheet.attributes) === (kind === "theme"),
        )
        .map((sheet) => sheet.href),
    lastSheet: () => fake.document.stylesheets().at(-1),
  };
};

export const pluginTab = (pluginId: string, viewId: string): ViewTarget => ({
  view: "plugin",
  plugin_id: pluginId,
  view_id: viewId,
});
