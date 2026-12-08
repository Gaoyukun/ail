import { Suspense, lazy } from "react";
import styles from "./rich.module.css";

const MarkdownBody = lazy(() => import("./markdown-body.tsx"));
const CodeBody = lazy(() => import("./code-body.tsx"));
const DiffBody = lazy(() => import("./diff-body.tsx"));

export interface MarkdownProps {
  readonly text: string;
}

export interface CodeBlockProps {
  readonly code: string;
  readonly language: string;
}

export interface DiffViewProps {
  readonly before: string;
  readonly after: string;
}

export const Markdown = ({ text }: MarkdownProps) => (
  <Suspense fallback={<div className={styles.pending}>{text}</div>}>
    <MarkdownBody text={text} />
  </Suspense>
);

export const CodeBlock = ({ code, language }: CodeBlockProps) => (
  <Suspense fallback={<pre className={styles.pendingCode}>{code}</pre>}>
    <CodeBody code={code} language={language} />
  </Suspense>
);

export const DiffView = ({ before, after }: DiffViewProps) => (
  <Suspense fallback={<pre className={styles.pendingCode}>{after}</pre>}>
    <DiffBody before={before} after={after} />
  </Suspense>
);
