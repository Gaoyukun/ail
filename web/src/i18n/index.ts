import { useLanguage } from "../runtime/react.tsx";
import type { Language } from "../runtime/react.tsx";
import { en, zh } from "./words.ts";
import type { WordKey } from "./words.ts";

export type { WordKey };

export interface Words {
  readonly language: Language;
  readonly t: (key: WordKey) => string;
}

export const wordsFor = (language: Language): Words => {
  const table: Readonly<Record<WordKey, string>> = language === "en" ? en : zh;
  return { language, t: (key) => table[key] };
};

export const useI18n = (): Words => wordsFor(useLanguage());

export interface WordTable<K extends string> {
  readonly zh: Readonly<Record<K, string>>;
  readonly en: Readonly<Record<K, string>>;
}

export interface AreaWords<K extends string> {
  readonly language: Language;
  readonly t: (key: K) => string;
}

export const defineWords = <K extends string>(zhTable: Readonly<Record<K, string>>, enTable: Readonly<Record<K, string>>): WordTable<K> =>
  Object.freeze({ zh: Object.freeze(zhTable), en: Object.freeze(enTable) });

export const defineLocalText = <K extends string>(table: WordTable<K>, key: K): { readonly zh: string; readonly en: string } => ({
  zh: table.zh[key],
  en: table.en[key],
});

export const areaWordsFor = <K extends string>(table: WordTable<K>, language: Language): AreaWords<K> => ({
  language,
  t: (key) => table[language][key],
});

export const useWords = <K extends string>(table: WordTable<K>): AreaWords<K> => areaWordsFor(table, useLanguage());
