import type { ComponentType } from "react";
import type { Language, ViewKind, ViewTarget } from "../runtime/react.tsx";

export type TargetOf<K extends ViewKind> = Extract<ViewTarget, { readonly view: K }>;

export interface TabProps<K extends ViewKind> {
  readonly tabId: string;
  readonly target: TargetOf<K>;
}

export interface ScopeProps {
  readonly tabId: string;
}

export interface LocalText {
  readonly zh: string;
  readonly en: string;
}

export type CenterView = Exclude<ViewKind, "config" | "telemetry">;

export type PageView = Extract<ViewKind, "config" | "telemetry">;

export interface ViewContribution<K extends CenterView> {
  readonly view: K;
  readonly Content: ComponentType<TabProps<K>>;
}

export type AnyViewContribution = { readonly [K in CenterView]: ViewContribution<K> }[CenterView];

export type ClassId = "session" | "review" | "presentation" | "goal" | "bash" | "job";

export interface ClassContribution {
  readonly id: ClassId;
  readonly Empty: ComponentType<ScopeProps>;
}

export interface PageContribution {
  readonly id: PageView;
  readonly Content: ComponentType<ScopeProps>;
}

export interface PageSectionContribution {
  readonly page: PageView;
  readonly id: string;
  readonly title: LocalText;
  readonly Content: ComponentType<ScopeProps>;
}

export interface RightTabContribution {
  readonly id: string;
  readonly order: number;
  readonly title: LocalText;
  readonly about: LocalText;
  readonly Content: ComponentType<ScopeProps>;
  readonly Actions?: ComponentType<ScopeProps>;
  readonly controlOnly?: boolean;
}

export interface AreaContribution {
  readonly area: string;
  readonly views: readonly AnyViewContribution[];
  readonly classes: readonly ClassContribution[];
  readonly pages: readonly PageContribution[];
  readonly sections: readonly PageSectionContribution[];
  readonly rightTabs: readonly RightTabContribution[];
}

export interface Registry {
  readonly views: { readonly [K in CenterView]?: ViewContribution<K> };
  readonly classes: Readonly<Partial<Record<ClassId, ClassContribution>>>;
  readonly pages: Readonly<Partial<Record<PageView, PageContribution>>>;
  readonly sections: readonly PageSectionContribution[];
  readonly rightTabs: readonly RightTabContribution[];
}

export const defineArea = (area: Partial<AreaContribution> & { readonly area: string }): AreaContribution =>
  Object.freeze({ views: [], classes: [], pages: [], sections: [], rightTabs: [], ...area });

const unique = (kind: string, ids: readonly string[]): void => {
  const seen = new Set<string>();
  for (const id of ids) {
    if (seen.has(id)) {
      throw new Error(`two contributions declare the ${kind} ${id}`);
    }
    seen.add(id);
  }
};

export const createRegistry = (areas: readonly AreaContribution[]): Registry => {
  unique("area", areas.map((area) => area.area));
  const views = areas.flatMap((area) => area.views);
  const classes = areas.flatMap((area) => area.classes);
  const pages = areas.flatMap((area) => area.pages);
  const sections = areas.flatMap((area) => area.sections);
  const rightTabs = areas.flatMap((area) => area.rightTabs);
  unique("view", views.map((item) => item.view));
  unique("class empty state", classes.map((item) => item.id));
  unique("page", pages.map((item) => item.id));
  unique("page section", sections.map((item) => `${item.page}/${item.id}`));
  unique("right tab", rightTabs.map((item) => item.id));
  return Object.freeze({
    views: Object.freeze(Object.fromEntries(views.map((item) => [item.view, item]))),
    classes: Object.freeze(Object.fromEntries(classes.map((item) => [item.id, item]))),
    pages: Object.freeze(Object.fromEntries(pages.map((item) => [item.id, item]))),
    sections: Object.freeze(sections),
    rightTabs: Object.freeze([...rightTabs].sort((a, b) => a.order - b.order)),
  });
};

export const viewOf = <K extends CenterView>(registry: Registry, view: K): ViewContribution<K> | undefined => registry.views[view];

export const localText = (text: LocalText, language: Language): string => text[language];
