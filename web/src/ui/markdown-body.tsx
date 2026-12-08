import type { ComponentProps } from "react";
import ReactMarkdown from "react-markdown";
import type { Components, ExtraProps } from "react-markdown";
import remarkGfm from "remark-gfm";
import { CodeBlock } from "./rich.tsx";
import type { MarkdownProps } from "./rich.tsx";
import styles from "./rich.module.css";

const LANGUAGE = /^language-([\w+#.-]+)$/;

const languageOf = (classes: unknown): string => {
  const names = Array.isArray(classes) ? classes.map(String) : [];
  for (const name of names) {
    const found = LANGUAGE.exec(name)?.[1];
    if (found !== undefined) {
      return found;
    }
  }
  return "text";
};

const MarkdownPre = ({ node, children }: ComponentProps<"pre"> & ExtraProps) => {
  const code = node?.children[0];
  if (code?.type !== "element" || code.tagName !== "code") {
    return <pre className={styles.pre}>{children}</pre>;
  }
  const text = code.children.map((part) => (part.type === "text" ? part.value : "")).join("");
  return <CodeBlock code={text.replace(/\n$/, "")} language={languageOf(code.properties["className"])} />;
};

const MarkdownLink = ({ href, children }: ComponentProps<"a"> & ExtraProps) => (
  <a href={href} target="_blank" rel="noreferrer noopener">
    {children}
  </a>
);

const MarkdownImage = ({ src, alt }: ComponentProps<"img"> & ExtraProps) => {
  const target = typeof src === "string" ? src : "";
  return (
    <a href={target} target="_blank" rel="noreferrer noopener" className={styles.image}>
      {alt === undefined || alt === "" ? target : alt}
    </a>
  );
};

const components: Components = Object.freeze({ pre: MarkdownPre, a: MarkdownLink, img: MarkdownImage });

const MarkdownBody = ({ text }: MarkdownProps) => (
  <div className={styles.markdown}>
    <ReactMarkdown remarkPlugins={[remarkGfm]} components={components}>
      {text}
    </ReactMarkdown>
  </div>
);

export default MarkdownBody;
