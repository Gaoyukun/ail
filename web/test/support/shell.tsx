import { act, cleanup, render } from "@testing-library/react";
import { StrictMode } from "react";
import type { ReactNode } from "react";
import { onTestFinished } from "vitest";
import type { AccessMode } from "../../src/domain/desk-client.ts";
import { NARROW_QUERY } from "../../src/runtime/layout.ts";
import type { ShellTheme } from "../../src/runtime/layout.ts";
import { DeskRuntimeProvider } from "../../src/runtime/react.tsx";
import { createDeskRuntime } from "../../src/runtime/runtime.ts";
import type { DeskRuntime } from "../../src/runtime/runtime.ts";
import { RegistryContext } from "../../src/shell/registry.tsx";
import { Shell } from "../../src/shell/Shell.tsx";
import { Framed } from "../../src/shell/Center.tsx";
import { createRegistry } from "../../src/ui/contributions.ts";
import type { AreaContribution } from "../../src/ui/contributions.ts";
import { createFakePlatform } from "./platform.ts";
import type { FakePlatform } from "./platform.ts";

export interface ShellOptions {
  readonly hash?: string;
  readonly search?: string;
  readonly accessMode?: AccessMode;
  readonly narrow?: boolean;
  readonly areas?: readonly AreaContribution[];
  readonly theme?: ShellTheme;
}

export interface Harness {
  readonly fake: FakePlatform;
  readonly runtime: DeskRuntime;
  readonly container: HTMLElement;
  readonly altKey: (digit: 1 | 2 | 3) => void;
  readonly step: (change: () => void) => void;
}

const Providers = ({ runtime, children }: { readonly runtime: DeskRuntime; readonly children: ReactNode }) => (
  <StrictMode>
    <DeskRuntimeProvider runtime={runtime}>{children}</DeskRuntimeProvider>
  </StrictMode>
);

const createHarness = (options: ShellOptions, ui: ReactNode): Harness => {
  const fake = createFakePlatform({ hash: options.hash ?? "", search: options.search ?? "" });
  fake.media.set(NARROW_QUERY, options.narrow ?? false);
  const runtime = createDeskRuntime(fake.platform, options.accessMode ?? "control");
  if (options.theme !== undefined) {
    runtime.layout.setTheme(options.theme);
  }
  runtime.start();
  const { container } = render(<Providers runtime={runtime}>{ui}</Providers>, {
    onCaughtError: () => undefined,
  });
  onTestFinished(() => {
    cleanup();
    runtime.stop();
  });
  const step = (change: () => void): void => {
    act(change);
  };
  return {
    fake,
    runtime,
    container,
    step,
    altKey: (digit) => {
      step(() => {
        fake.document.press({
          key: String(digit),
          code: `Digit${digit}`,
          altKey: true,
          ctrlKey: false,
          metaKey: false,
          shiftKey: false,
          defaultPrevented: false,
          preventDefault: () => undefined,
        });
      });
    },
  };
};

export const renderShell = (options: ShellOptions = {}): Harness =>
  createHarness(options, <Shell registry={createRegistry(options.areas ?? [])} />);

export const renderClassFrames = (options: ShellOptions, classIds: readonly string[]): Harness =>
  createHarness(
    options,
    <RegistryContext value={createRegistry(options.areas ?? [])}>
      {classIds.map((classId) => (
        <Framed key={classId} classId={classId} alone={false} />
      ))}
    </RegistryContext>,
  );

export const renderWith = (options: ShellOptions, ui: ReactNode): Harness => createHarness(options, ui);

export const regionOf = (root: ParentNode, region: string): HTMLElement | null =>
  root.querySelector<HTMLElement>(`[data-region="${region}"]`);
