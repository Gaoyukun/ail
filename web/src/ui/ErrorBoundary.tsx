import { Component } from "react";
import type { ErrorInfo, ReactNode } from "react";
import { useI18n } from "../i18n/index.ts";
import { useRuntime } from "../runtime/react.tsx";
import { ErrorAlert } from "./ErrorAlert.tsx";
import styles from "./alert.module.css";

interface BoundaryProps {
  readonly owner: string;
  readonly crashed: string;
  readonly onError: (owner: string, error: unknown, info: ErrorInfo) => void;
  readonly children: ReactNode;
}

interface BoundaryState {
  readonly error: { readonly value: unknown } | null;
}

class Boundary extends Component<BoundaryProps, BoundaryState> {
  override state: BoundaryState = { error: null };

  static getDerivedStateFromError(error: unknown): BoundaryState {
    return { error: { value: error } };
  }

  override componentDidCatch(error: unknown, info: ErrorInfo): void {
    this.props.onError(this.props.owner, error, info);
  }

  override render(): ReactNode {
    const { error } = this.state;
    if (error === null) {
      return this.props.children;
    }
    return (
      <section className={styles.crash} data-crashed={this.props.owner}>
        <p className={styles.owner}>
          {this.props.owner} · {this.props.crashed}
        </p>
        <ErrorAlert error={error.value} />
      </section>
    );
  }
}

export const ErrorBoundary = ({ owner, children }: { readonly owner: string; readonly children: ReactNode }) => {
  const { log } = useRuntime();
  const { t } = useI18n();
  const onError = (crashed: string, error: unknown, info: ErrorInfo): void => {
    log("error", "shell.render_crash", {
      owner: crashed,
      error: error instanceof Error ? error.message : String(error),
      stack: info.componentStack ?? null,
    });
  };
  return (
    <Boundary owner={owner} crashed={t("shell.render_crash")} onError={onError}>
      {children}
    </Boundary>
  );
};
