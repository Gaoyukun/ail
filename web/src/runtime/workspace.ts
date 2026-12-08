import { Actions, DockLocation, Model, TabNode, TabSetNode } from "flexlayout-react";
import type { IJsonModel, IJsonTabNode } from "flexlayout-react";
import { createStore } from "zustand/vanilla";
import type { AccessMode } from "../domain/desk-client.ts";
import type { ReadStore } from "../domain/live.ts";
import { formatViewHash, itemKeyOf, placeOf, pluginClassId, remountsOn } from "../domain/navigation.ts";
import type { FixedClassId, PageId, ParsedView, ReportKind, ViewTarget } from "../domain/navigation.ts";
import type { LogFields, LogLevel } from "../domain/ports.ts";
import type { RouteStore } from "../domain/route-store.ts";
import { canPin, trimChats } from "./chats.ts";
import type { ChatEntry } from "./chats.ts";
import type { PluginsState } from "./plugins.ts";

export const RECENT_LIMIT = 10;

export const NEW_CHAT = "chat-new";

const CHAT_PREFIX = "chat:";

export const chatTabId = (sessionId: string): string => `${CHAT_PREFIX}${sessionId}`;

export const pageTabId = (page: PageId): string => `page:${page}`;

export const rightTabId = (id: string): string => `right:${id}`;

export type SoloClassId = "session" | "goal";

export const soloClassOf = (id: string): SoloClassId | null => (id === "session" || id === "goal" ? id : null);

export type ShellMode =
  | { readonly kind: "desk" }
  | { readonly kind: "solo"; readonly classId: SoloClassId | null }
  | { readonly kind: "panel"; readonly id: string }
  | { readonly kind: "invalid"; readonly id: string };

export const shellModeOf = (search: string): ShellMode => {
  const params = new URLSearchParams(search);
  const panel = params.get("panel");
  if (panel !== null) {
    return { kind: "panel", id: panel };
  }
  const solo = params.get("solo");
  if (solo === null) {
    return { kind: "desk" };
  }
  if (solo === "") {
    return { kind: "solo", classId: null };
  }
  const classId = soloClassOf(solo);
  return classId === null ? { kind: "invalid", id: solo } : { kind: "solo", classId };
};

export const fixedClassesOf = (accessMode: AccessMode): readonly FixedClassId[] =>
  accessMode === "control" ? ["session", "review", "presentation", "goal", "bash"] : ["session", "review", "presentation", "goal"];

export interface ClassState {
  readonly id: string;
  readonly target: ViewTarget | null;
  readonly serial: number;
  readonly recent: readonly ViewTarget[];
  readonly fresh: readonly string[];
}

export interface ReportFailure {
  readonly reportId: string;
  readonly error: unknown;
}

export interface WorkspaceState {
  readonly mode: ShellMode;
  readonly classes: Readonly<Record<string, ClassState>>;
  readonly tabs: readonly string[];
  readonly front: string | null;
  readonly chats: readonly string[];
  readonly pinned: readonly string[];
  readonly chatFront: string | null;
  readonly visible: readonly string[];
  readonly hideGen: Readonly<Record<string, number>>;
  readonly page: PageId | null;
  readonly invalid: string | null;
  readonly reportFailure: ReportFailure | null;
}

export interface ArriveOptions {
  readonly holdIfFront: boolean;
}

export interface Workspace {
  readonly outer: Model;
  readonly chat: Model;
  readonly store: ReadStore<WorkspaceState>;
  readonly open: (target: ViewTarget) => void;
  readonly arrive: (target: ViewTarget, kind: ReportKind | null, options: ArriveOptions) => void;
  readonly showNewChat: () => void;
  readonly showEmpty: (classId: string) => void;
  readonly togglePin: (sessionId: string) => void;
  readonly canPin: () => boolean;
  readonly closePage: () => void;
  readonly dismissInvalid: () => void;
  readonly dismissReportFailure: () => void;
  readonly frontTarget: () => ViewTarget | null;
  readonly start: () => void;
  readonly stop: () => void;
}

export interface WorkspaceDeps {
  readonly accessMode: AccessMode;
  readonly mode: ShellMode;
  readonly route: RouteStore;
  readonly narrow: ReadStore<boolean>;
  readonly rightShown: ReadStore<boolean>;
  readonly rightTab: ReadStore<string>;
  readonly chatLimit: ReadStore<number>;
  readonly plugins: ReadStore<PluginsState>;
  readonly reportKind: (reportId: string) => ReportKind | null;
  readonly fetchReportKind: (reportId: string) => Promise<ReportKind>;
  readonly toCenter: () => void;
  readonly log: (level: LogLevel, event: string, fields: LogFields) => void;
}

const OUTER_MAIN = "classes";

const CHAT_MAIN = "chats";

const LAYER_GLOBAL = Object.freeze({
  tabEnableRename: false,
  tabEnablePopout: false,
  tabEnablePopoutIcon: false,
  tabEnableFloat: false,
  tabEnableFloatIcon: false,
  tabEnablePin: false,
  tabEnableRenderOnDemand: true,
  tabSetEnableTabGroups: false,
});

const classTab = (id: string, closable: boolean): IJsonTabNode => ({ type: "tab", id, name: id, component: "class", enableClose: closable });

const outerJson = (fixed: readonly FixedClassId[]): IJsonModel => ({
  global: { ...LAYER_GLOBAL, tabEnableClose: false, tabSetEnableMaximize: true },
  borders: [],
  layout: {
    type: "row",
    children: [
      { type: "tabset", id: OUTER_MAIN, enableDeleteWhenEmpty: false, selected: 0, children: fixed.map((id) => classTab(id, false)) },
    ],
  },
});

const newChatTab = (): IJsonTabNode => ({ type: "tab", id: NEW_CHAT, name: NEW_CHAT, component: "new-chat", enableClose: false });

const chatJson = (): IJsonModel => ({
  global: { ...LAYER_GLOBAL, tabEnableClose: true, tabSetEnableMaximize: false, tabSetEnableSingleTabStretch: true },
  borders: [],
  layout: { type: "row", children: [{ type: "tabset", id: CHAT_MAIN, enableDeleteWhenEmpty: false, children: [newChatTab()] }] },
});

interface Inspected {
  readonly tabs: readonly string[];
  readonly visible: readonly string[];
  readonly active: string | null;
}

const activeTabsetOf = (model: Model): TabSetNode | undefined => model.getActiveTabset() ?? model.getFirstTabSet();

const tabsetFor = (model: Model): TabSetNode => {
  const found = activeTabsetOf(model);
  if (found === undefined) {
    throw new Error("the layout has no tabset");
  }
  return found;
};

const tabsetsOf = (model: Model): TabSetNode[] => {
  const found: TabSetNode[] = [];
  model.visitNodes((node) => {
    if (node instanceof TabSetNode) {
      found.push(node);
    }
  });
  return found;
};

const inspect = (model: Model): Inspected => {
  const maximized = model.getMaximizedTabset() ?? null;
  const tabs: string[] = [];
  const visible: string[] = [];
  model.visitNodes((node) => {
    if (node instanceof TabNode) {
      tabs.push(node.getId());
      if (node.isSelected() && (maximized === null || node.getParent() === maximized)) {
        visible.push(node.getId());
      }
    }
  });
  const selected = activeTabsetOf(model)?.getSelectedNode();
  return { tabs, visible, active: selected === undefined ? null : selected.getId() };
};

const sameList = (a: readonly string[], b: readonly string[]): boolean =>
  a.length === b.length && a.every((item, index) => item === b[index]);

const tabOf = (model: Model, id: string): TabNode | null => {
  const node = model.getNodeById(id);
  return node instanceof TabNode ? node : null;
};

const remember = (recent: readonly ViewTarget[], target: ViewTarget): readonly ViewTarget[] => {
  const key = itemKeyOf(target);
  return [target, ...recent.filter((item) => itemKeyOf(item) !== key)].slice(0, RECENT_LIMIT);
};

const withKey = (keys: readonly string[], key: string): readonly string[] => (keys.includes(key) ? keys : [...keys, key]);

const emptyClass = (id: string): ClassState => ({ id, target: null, serial: 0, recent: [], fresh: [] });

const seenOf = (known: ClassState): readonly string[] => {
  if (known.target === null) {
    return [];
  }
  const key = itemKeyOf(known.target);
  const remembered = known.recent.find((item) => itemKeyOf(item) === key);
  return remembered === undefined || formatViewHash(remembered) === formatViewHash(known.target) ? [key] : [];
};

const hashOf = (parsed: ParsedView): string => (parsed.kind === "none" ? "" : parsed.hash);

export const createWorkspace = (deps: WorkspaceDeps): Workspace => {
  const { mode, route, log } = deps;
  const centerless = mode.kind === "panel" || mode.kind === "invalid";
  const fixed = fixedClassesOf(deps.accessMode);
  const outer = Model.fromJson(outerJson(fixed));
  const chat = Model.fromJson(chatJson());
  const classes = new Map<string, ClassState>(fixed.map((id) => [id, emptyClass(id)]));
  const pluginClasses = new Map<string, string>();
  const pinned = new Set<string>();
  const seen = new Map<string, number>();
  const detach: (() => void)[] = [];
  const maximizedByUs = new Map<Model, string>();
  let page: PageId | null = null;
  let depth = 0;
  let seenClock = 0;
  let resolving: object | null = null;
  let handled = "";
  let echoing = false;

  const store = createStore<WorkspaceState>(() => ({
    mode,
    classes: Object.fromEntries(classes),
    tabs: [...fixed],
    front: "session",
    chats: [],
    pinned: [],
    chatFront: null,
    visible: [],
    hideGen: {},
    page: null,
    invalid: null,
    reportFailure: null,
  }));

  const classState = (id: string): ClassState => {
    const known = classes.get(id);
    if (known === undefined) {
      throw new Error(`the workspace has no class ${id}`);
    }
    return known;
  };

  const frontTarget = (): ViewTarget | null => {
    if (page !== null) {
      return { view: page };
    }
    const state = store.getState();
    if (state.front === null) {
      return null;
    }
    if (state.front === "session") {
      return state.chatFront === null ? null : { view: "session", session_id: state.chatFront };
    }
    return classes.get(state.front)?.target ?? null;
  };

  const syncHash = (): void => {
    const state = store.getState();
    if (centerless || state.invalid !== null || state.reportFailure !== null || resolving !== null) {
      return;
    }
    const current = hashOf(route.getState());
    if (current !== handled) {
      return;
    }
    const target = frontTarget();
    const next = target === null ? "" : formatViewHash(target);
    if (next === current) {
      return;
    }
    handled = next;
    echoing = true;
    try {
      if (target === null) {
        route.clear();
      } else {
        route.navigate(target);
      }
    } finally {
      echoing = false;
    }
  };

  const chatEntries = (shown: readonly string[]): ChatEntry[] =>
    inspect(chat)
      .tabs.filter((id) => id.startsWith(CHAT_PREFIX))
      .map((id) => {
        const sessionId = id.slice(CHAT_PREFIX.length);
        return { id: sessionId, pinned: pinned.has(sessionId), seen: seen.get(sessionId) ?? 0, shown: shown.includes(id) };
      });

  const project = (): void => {
    const previous = store.getState();
    const outerSeen = inspect(outer);
    const chatSeen = inspect(chat);
    const centerShown = !centerless && page === null;
    const outerVisible = centerShown ? outerSeen.visible : [];
    const chatVisible = outerVisible.includes("session") ? chatSeen.visible : [];
    const rightVisible = deps.rightShown.getState()
      ? [rightTabId(mode.kind === "panel" ? mode.id : deps.rightTab.getState())]
      : [];
    const pageVisible = page === null || centerless ? [] : [pageTabId(page)];
    const visible = [...outerVisible, ...chatVisible, ...rightVisible, ...pageVisible].sort();
    const hidden = previous.visible.filter((id) => !visible.includes(id));
    const hideGen =
      hidden.length === 0
        ? previous.hideGen
        : { ...previous.hideGen, ...Object.fromEntries(hidden.map((id) => [id, (previous.hideGen[id] ?? 0) + 1])) };
    for (const id of chatVisible) {
      if (id.startsWith(CHAT_PREFIX)) {
        seenClock += 1;
        seen.set(id.slice(CHAT_PREFIX.length), seenClock);
      }
    }
    for (const id of [...classes.keys()]) {
      if (!outerSeen.tabs.includes(id)) {
        classes.delete(id);
        pluginClasses.delete(id);
      }
    }
    const chats = chatSeen.tabs.filter((id) => id.startsWith(CHAT_PREFIX)).map((id) => id.slice(CHAT_PREFIX.length));
    for (const id of [...pinned]) {
      if (!chats.includes(id)) {
        pinned.delete(id);
      }
    }
    for (const id of outerVisible) {
      const known = classes.get(id);
      if (known === undefined || known.fresh.length === 0) {
        continue;
      }
      const looked =
        id === "session"
          ? chatVisible.filter((tab) => tab.startsWith(CHAT_PREFIX)).map((tab) => itemKeyOf({ view: "session", session_id: tab.slice(CHAT_PREFIX.length) }))
          : seenOf(known);
      const fresh = known.fresh.filter((key) => !looked.includes(key));
      if (fresh.length !== known.fresh.length) {
        classes.set(id, { ...known, fresh });
      }
    }
    const nextClasses = Object.fromEntries(classes);
    const sameClasses =
      Object.keys(nextClasses).length === Object.keys(previous.classes).length &&
      Object.entries(nextClasses).every(([id, value]) => previous.classes[id] === value);
    const pinnedList = chats.filter((id) => pinned.has(id));
    const chatActive = chatSeen.active;
    store.setState({
      classes: sameClasses ? previous.classes : nextClasses,
      tabs: sameList(outerSeen.tabs, previous.tabs) ? previous.tabs : outerSeen.tabs,
      front: outerSeen.active,
      chats: sameList(chats, previous.chats) ? previous.chats : chats,
      pinned: sameList(pinnedList, previous.pinned) ? previous.pinned : pinnedList,
      chatFront: chatActive !== null && chatActive.startsWith(CHAT_PREFIX) ? chatActive.slice(CHAT_PREFIX.length) : null,
      visible: sameList(visible, previous.visible) ? previous.visible : visible,
      hideGen,
      page,
    });
    syncHash();
  };

  const fit = (model: Model): void => {
    const maximized = model.getMaximizedTabset() ?? null;
    const ours = maximizedByUs.get(model) ?? null;
    if (deps.narrow.getState()) {
      const active = activeTabsetOf(model);
      if (active !== undefined && tabsetsOf(model).length > 1 && maximized !== active) {
        if (maximized !== null) {
          model.doAction(Actions.maximizeToggle(maximized.getId()));
        }
        model.doAction(Actions.maximizeToggle(active.getId()));
        maximizedByUs.set(model, active.getId());
      }
      return;
    }
    if (ours !== null && maximized !== null && maximized.getId() === ours) {
      model.doAction(Actions.maximizeToggle(ours));
    }
    maximizedByUs.delete(model);
  };

  const batch = (work: () => void): void => {
    depth += 1;
    try {
      work();
    } finally {
      if (depth === 1) {
        try {
          fit(outer);
          fit(chat);
        } finally {
          depth -= 1;
        }
        project();
      } else {
        depth -= 1;
      }
    }
  };

  const onAfterAction = (): void => {
    if (depth === 0) {
      batch(() => undefined);
    }
  };

  outer.addChangeListener({ onAfterAction });
  chat.addChangeListener({ onAfterAction });

  const bringForward = (model: Model, id: string): void => {
    const node = tabOf(model, id);
    if (node === null) {
      throw new Error(`the workspace has no tab ${id}`);
    }
    const maximized = model.getMaximizedTabset();
    if (maximized !== undefined && maximized !== node.getParent()) {
      model.doAction(Actions.maximizeToggle(maximized.getId()));
    }
    model.doAction(Actions.selectTab(id));
  };

  const mainTabset = (): TabSetNode => {
    const parent = tabOf(outer, "session")?.getParent();
    return parent instanceof TabSetNode ? parent : tabsetFor(outer);
  };

  const addClass = (classId: string, closable: boolean): void => {
    if (tabOf(outer, classId) !== null) {
      return;
    }
    const tabset = mainTabset();
    const anchored = tabset
      .getChildren()
      .map((child) => child.getId())
      .reduce((last, id, index) => ((fixed as readonly string[]).includes(id) || pluginClasses.has(id) ? index + 1 : last), 0);
    outer.doAction(Actions.addNode(classTab(classId, closable), tabset.getId(), DockLocation.CENTER, closable ? -1 : anchored, false));
    if (!classes.has(classId)) {
      classes.set(classId, emptyClass(classId));
    }
  };

  const apply = (classId: string, target: ViewTarget): void => {
    const current = classState(classId);
    const recent = remember(current.recent, target);
    if (target.view === "session") {
      classes.set(classId, { ...current, recent });
      return;
    }
    const serial = current.target === null || remountsOn(current.target, target) ? current.serial + 1 : current.serial;
    classes.set(classId, { ...current, target, serial, recent });
  };

  const trim = (keep: string | null): void => {
    const shown = inspect(chat).visible;
    const { close, unpin } = trimChats(chatEntries(shown), deps.chatLimit.getState(), keep);
    for (const id of unpin) {
      pinned.delete(id);
    }
    for (const id of close) {
      chat.doAction(Actions.deleteTab(chatTabId(id)));
    }
  };

  const placeChat = (sessionId: string, select: boolean): void => {
    const id = chatTabId(sessionId);
    if (tabOf(chat, id) !== null) {
      if (select) {
        bringForward(chat, id);
      }
      return;
    }
    const placeholder = tabOf(chat, NEW_CHAT);
    const parent = placeholder?.getParent();
    const tabset = parent instanceof TabSetNode ? parent : tabsetFor(chat);
    const index = placeholder === null ? -1 : tabset.getChildren().indexOf(placeholder);
    chat.doAction(
      Actions.addNode({ type: "tab", id, name: sessionId, component: "chat" }, tabset.getId(), DockLocation.CENTER, index, select),
    );
    if (placeholder !== null && select) {
      chat.doAction(Actions.deleteTab(NEW_CHAT));
    }
    trim(sessionId);
  };

  const closableFor = (classId: string): boolean =>
    !(fixed as readonly string[]).includes(classId) && !pluginClasses.has(classId);

  const place = (target: ViewTarget, kind: ReportKind | null): void => {
    batch(() => {
      const classId = placeOf(target, kind).id;
      addClass(classId, closableFor(classId));
      apply(classId, target);
      if (target.view === "session") {
        placeChat(target.session_id, true);
      }
      bringForward(outer, classId);
    });
  };

  const resolve = (target: Extract<ViewTarget, { readonly view: "report" }>): void => {
    const token = {};
    resolving = token;
    deps.fetchReportKind(target.report_id).then(
      (kind) => {
        if (resolving === token) {
          resolving = null;
          place(target, kind);
        }
      },
      (error: unknown) => {
        if (resolving === token) {
          resolving = null;
          log("warn", "navigation.report_unresolved", { report_id: target.report_id, error: String(error) });
          store.setState({ reportFailure: { reportId: target.report_id, error } });
        }
      },
    );
  };

  const open = (target: ViewTarget): void => {
    resolving = null;
    store.setState({ invalid: null, reportFailure: null });
    if (target.view === "config" || target.view === "telemetry") {
      page = target.view;
      project();
      return;
    }
    page = null;
    if (target.view === "report") {
      const kind = deps.reportKind(target.report_id);
      if (kind === null) {
        resolve(target);
        project();
        return;
      }
      place(target, kind);
      return;
    }
    place(target, null);
  };

  const arrive = (target: ViewTarget, kind: ReportKind | null, options: ArriveOptions): void => {
    batch(() => {
      const classId = placeOf(target, kind).id;
      const shown = store.getState().visible.includes(classId);
      addClass(classId, closableFor(classId));
      const key = itemKeyOf(target);
      if (shown && options.holdIfFront) {
        const current = classState(classId);
        classes.set(classId, { ...current, recent: remember(current.recent, target), fresh: withKey(current.fresh, key) });
        return;
      }
      apply(classId, target);
      if (target.view === "session") {
        placeChat(target.session_id, shown);
      }
      if (!shown) {
        const current = classState(classId);
        classes.set(classId, { ...current, fresh: withKey(current.fresh, key) });
      }
    });
  };

  const syncPlugins = (): void => {
    const state = deps.plugins.getState();
    const order = state.listing.status === "ready" ? state.listing.plugins.map((plugin) => plugin.id) : [];
    const mounted = Object.values(state.mounted).sort(
      (a, b) => (order.indexOf(a.id) + 1 || Number.MAX_SAFE_INTEGER) - (order.indexOf(b.id) + 1 || Number.MAX_SAFE_INTEGER),
    );
    batch(() => {
      for (const plugin of mounted) {
        for (const view of plugin.views) {
          const classId = pluginClassId(plugin.id, view.id);
          const known = tabOf(outer, classId);
          if (known === null) {
            pluginClasses.set(classId, plugin.id);
            addClass(classId, false);
            apply(classId, { view: "plugin", plugin_id: plugin.id, view_id: view.id });
          } else if (!pluginClasses.has(classId)) {
            pluginClasses.set(classId, plugin.id);
            outer.doAction(Actions.updateNodeAttributes(classId, { enableClose: false }));
          }
        }
      }
      for (const [classId, pluginId] of [...pluginClasses]) {
        if (state.mounted[pluginId] === undefined && state.failures[pluginId] === undefined) {
          pluginClasses.delete(classId);
          if (tabOf(outer, classId) !== null) {
            outer.doAction(Actions.deleteTab(classId));
          }
        }
      }
    });
  };

  const onRoute = (): void => {
    const parsed = route.getState();
    handled = hashOf(parsed);
    if (parsed.kind === "none") {
      return;
    }
    if (parsed.kind === "invalid") {
      resolving = null;
      store.setState({ invalid: parsed.hash, reportFailure: null });
      return;
    }
    const front = frontTarget();
    const state = store.getState();
    if (front === null || formatViewHash(front) !== parsed.hash || state.invalid !== null || state.reportFailure !== null) {
      open(parsed.target);
    }
    if (!echoing) {
      deps.toCenter();
    }
  };

  const showNewChat = (): void => {
    batch(() => {
      if (tabOf(chat, NEW_CHAT) === null) {
        const tabset = tabsetFor(chat);
        chat.doAction(Actions.addNode(newChatTab(), tabset.getId(), DockLocation.CENTER, -1, true));
      } else {
        bringForward(chat, NEW_CHAT);
      }
      page = null;
      bringForward(outer, "session");
    });
    deps.toCenter();
  };

  const showEmpty = (classId: string): void => {
    batch(() => {
      const current = classState(classId);
      classes.set(classId, { ...current, target: null, serial: current.serial + 1 });
      page = null;
      bringForward(outer, classId);
    });
    deps.toCenter();
  };

  const togglePin = (sessionId: string): void => {
    if (pinned.has(sessionId)) {
      pinned.delete(sessionId);
    } else if (canPin(chatEntries([]), deps.chatLimit.getState())) {
      pinned.add(sessionId);
    } else {
      return;
    }
    project();
  };

  const start = (): void => {
    if (mode.kind === "solo" && mode.classId !== null) {
      showEmpty(mode.classId);
    }
    onRoute();
    detach.push(
      route.subscribe(onRoute),
      deps.narrow.subscribe(() => batch(() => undefined)),
      deps.rightShown.subscribe(project),
      deps.rightTab.subscribe(project),
      deps.chatLimit.subscribe(() => batch(() => trim(null))),
      deps.plugins.subscribe(syncPlugins),
    );
    syncPlugins();
    batch(() => undefined);
  };

  const stop = (): void => {
    for (const off of detach.splice(0)) {
      off();
    }
  };

  return Object.freeze({
    outer,
    chat,
    store,
    open,
    arrive,
    showNewChat,
    showEmpty,
    togglePin,
    canPin: () => canPin(chatEntries([]), deps.chatLimit.getState()),
    closePage: () => {
      page = null;
      project();
    },
    dismissInvalid: () => {
      store.setState({ invalid: null });
      project();
    },
    dismissReportFailure: () => {
      store.setState({ reportFailure: null });
      project();
    },
    frontTarget,
    start,
    stop,
  });
};
