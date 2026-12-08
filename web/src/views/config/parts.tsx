import { createContext, use } from "react";
import type { ReactNode } from "react";
import { useWords } from "../../i18n/index.ts";
import styles from "./config.module.css";
import type { SectionId } from "./layout.ts";
import { CONFIG_WORDS } from "./words.ts";

export type Anchor = (id: SectionId) => (element: HTMLElement | null) => () => void;

export const ConfigAnchors = createContext<Anchor | null>(null);

export const Block = ({ id, children }: { readonly id: SectionId; readonly children: ReactNode }) => {
  const { t } = useWords(CONFIG_WORDS);
  const anchor = use(ConfigAnchors);
  return (
    <section ref={anchor === null ? undefined : anchor(id)} className={styles.block} aria-labelledby={`config-${id}`} data-config-section={id}>
      <header className={styles.blockHead}>
        <h3 id={`config-${id}`}>{t(`config.section.${id}`)}</h3>
        <p className={styles.about}>{t(`config.about.${id}`)}</p>
      </header>
      {children}
    </section>
  );
};

export const SaveBar = ({ dirty, busy, children }: { readonly dirty: boolean; readonly busy: boolean; readonly children: ReactNode }) => {
  const { t } = useWords(CONFIG_WORDS);
  const open = dirty || busy;
  return (
    <div className={styles.savebar} data-open={open} data-savebar="">
      {open ? <span className={styles.savebarNote}>{t("config.unsaved")}</span> : null}
      {children}
    </div>
  );
};
