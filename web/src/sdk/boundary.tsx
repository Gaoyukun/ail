import { Component, use } from "react";
import type { JSX, ReactNode } from "react";
import { PluginMountContext, useSdkHost } from "./host.ts";
import type { RenderCrash } from "./host.ts";

export const RENDER_CRASH = "PLUGIN_RENDER_CRASH";

interface BoundaryProps {
  readonly pluginId: string;
  readonly owner: string;
  readonly surface: string;
  readonly report: (crash: RenderCrash) => void;
  readonly children: ReactNode;
}

interface BoundaryState {
  readonly message: string | null;
}

const messageOf = (error: unknown): string => (error instanceof Error ? error.message : String(error));

const CRASH_STYLE = Object.freeze({
  margin: "0.5rem",
  padding: "0.5rem 0.75rem",
  border: "1px solid var(--desk-red)",
  borderRadius: "6px",
  background: "var(--desk-red-soft)",
  color: "var(--desk-ink)",
  overflowWrap: "anywhere",
} as const);

class Boundary extends Component<BoundaryProps, BoundaryState> {
  override state: BoundaryState = { message: null };

  static getDerivedStateFromError(error: unknown): BoundaryState {
    return { message: messageOf(error) };
  }

  override componentDidCatch(error: unknown): void {
    this.props.report({ pluginId: this.props.owner, surface: this.props.surface, message: messageOf(error) });
  }

  override render(): ReactNode {
    const { message } = this.state;
    if (message === null) {
      return this.props.children;
    }
    return (
      <section
        role="alert"
        style={CRASH_STYLE}
        data-plugin-crash={this.props.pluginId}
        data-surface={this.props.surface}
        data-stage="render"
        data-code={RENDER_CRASH}
      >
        <strong>{RENDER_CRASH}</strong> <span>{`${this.props.pluginId} · ${this.props.surface} · render`}</span>
        <p>{message}</p>
      </section>
    );
  }
}

export function PluginErrorBoundary({
  pluginId,
  surface,
  children,
}: {
  pluginId: string;
  surface: string;
  children: ReactNode;
}): JSX.Element {
  const { reportCrash } = useSdkHost();
  const mounted = use(PluginMountContext);
  return (
    <Boundary pluginId={pluginId} owner={mounted ?? pluginId} surface={surface} report={reportCrash}>
      {children}
    </Boundary>
  );
}
