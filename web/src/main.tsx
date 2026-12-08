import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { createPluginHost } from "./plugins/host.ts";
import { PLUGIN_AREA } from "./plugins/tab.tsx";
import { createBrowserPlatform } from "./platform/browser.ts";
import { DeskRuntimeProvider } from "./runtime/react.tsx";
import { bootRuntime } from "./runtime/runtime.ts";
import { BootFailure, Shell } from "./shell/Shell.tsx";
import { createRegistry } from "./ui/contributions.ts";
import { AREAS } from "./views/index.ts";

const mount = async (): Promise<void> => {
  const platform = createBrowserPlatform();
  const root = createRoot(platform.document.root());
  try {
    const registry = createRegistry([...AREAS, PLUGIN_AREA]);
    const runtime = await bootRuntime(platform);
    runtime.start();
    createPluginHost(runtime, platform).start();
    root.render(
      <StrictMode>
        <DeskRuntimeProvider runtime={runtime}>
          <Shell registry={registry} />
        </DeskRuntimeProvider>
      </StrictMode>,
    );
  } catch (error) {
    platform.log("error", "shell.boot_failed", { error: String(error) });
    root.render(
      <StrictMode>
        <BootFailure error={error} />
      </StrictMode>,
    );
  }
};

void mount();
