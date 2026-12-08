import type { Desk, DeskContext } from "./desk.ts";
import { alertPage, make, messageOf, timeOf, whenParsed } from "./page.ts";
import type { KitEnv } from "./page.ts";
import { applySkin } from "./skin.ts";
import { PRESENT_WORDS } from "./words.ts";

export interface Present {
  readonly next: () => void;
  readonly prev: () => void;
  readonly go: (slide: number, step?: number) => void;
}

declare global {
  interface Window {
    present?: Present;
  }
}

const WIDTH = 1920;
const HEIGHT = 1080;
const TYPING = "input, textarea, select, [contenteditable]:not([contenteditable='false']), [data-interactive]";
const PRESSABLE = "a[href], button, summary, label, video, audio";
const STEP = /^[1-9]\d*$/;
const STEPS = /^[1-9]\d*(\s+[1-9]\d*)*$/;

interface Press {
  readonly x: number;
  readonly y: number;
  readonly mouse: boolean;
  readonly focused: boolean;
}

export const startPresent = (env: KitEnv): void => {
  const win = env.window;
  const doc = win.document;
  const lang = applySkin(win, env.icon);
  const text = PRESENT_WORDS[lang];

  const fail = (message: string): never => {
    alertPage(doc, `Presentation kit: ${message}`);
    throw new Error(`Presentation kit: ${message}`);
  };

  const stepCounts = (slides: readonly HTMLElement[]): number[] =>
    slides.map((slide, index) => {
      const used = new Set<number>();
      for (const element of slide.querySelectorAll("[data-step]")) {
        const n = element.getAttribute("data-step") ?? "";
        if (!STEP.test(n)) {
          fail(`slide ${index + 1}: data-step="${n}" must be a whole number from 1`);
        }
        used.add(Number(n));
      }
      for (const element of slide.querySelectorAll("[data-focus]")) {
        const given = element.getAttribute("data-focus") ?? "";
        const list = given.trim();
        if (!STEPS.test(list)) {
          fail(`slide ${index + 1}: data-focus="${given}" must list whole numbers from 1, like "2" or "2 4"`);
        }
        if (element.matches("[data-step]")) {
          fail(`slide ${index + 1}: an element has both data-step and data-focus; put one on an element inside the other`);
        }
        for (const n of list.split(/\s+/)) {
          used.add(Number(n));
        }
      }
      const count = used.size > 0 ? Math.max(...used) : 0;
      for (let n = 1; n <= count; n += 1) {
        if (!used.has(n)) {
          fail(`slide ${index + 1} has no step ${n}: data-step and data-focus count steps 1, 2, 3 … with no gap`);
        }
      }
      if (slide.querySelectorAll("aside.notes").length > 1) {
        fail(`slide ${index + 1} has more than one aside.notes`);
      }
      return count;
    });

  const drawChapters = (slides: readonly HTMLElement[]): void => {
    const chapters: string[] = [];
    slides.forEach((slide, index) => {
      const name = slide.getAttribute("data-chapter");
      if (name === null || name === chapters.at(-1)) {
        return;
      }
      if (name.trim() === "") {
        fail(`slide ${index + 1}: data-chapter is empty`);
      }
      if (chapters.includes(name)) {
        const after = chapters.at(-1) ?? "";
        fail(`slide ${index + 1}: chapter "${name}" comes back after "${after}"; a chapter's slides come one after another`);
      }
      chapters.push(name);
    });
    for (const slide of slides) {
      const own = slide.getAttribute("data-chapter");
      if (own === null) {
        continue;
      }
      const rail = make(doc, "nav", "present-chapters");
      for (const name of chapters) {
        const item = doc.createElement("span");
        item.textContent = name;
        if (name === own) {
          item.setAttribute("aria-current", "step");
        }
        rail.append(item);
      }
      slide.prepend(rail);
    }
  };

  const drawFeedback = (desk: Desk, slide: HTMLElement): void => {
    const key = `ail.feedback.draft.v1:${desk.reportId ?? ""}:${desk.version ?? ""}`;
    const form = make(doc, "div", "present-feedback");
    const box = make(doc, "textarea", "present-feedback-text");
    box.placeholder = text.feedback;
    box.setAttribute("aria-label", text.feedback);
    const status = make(doc, "div", "present-feedback-status");
    status.setAttribute("role", "status");
    const button = make(doc, "button", "present-feedback-submit", text.submit);
    button.type = "button";
    const actions = make(doc, "div", "present-feedback-actions");
    actions.append(status, button);
    form.append(box, actions);
    slide.append(form);
    box.value = env.storage.get(key) ?? "";
    box.addEventListener("input", () => env.storage.set(key, box.value));

    let busy = false;
    const say = (message: string, kind = ""): void => {
      status.textContent = message;
      status.dataset["kind"] = kind;
    };
    const lock = (off: boolean): void => {
      box.disabled = off;
      button.disabled = off;
    };
    const submit = async (): Promise<void> => {
      if (busy) {
        return;
      }
      if (box.value.trim() === "") {
        box.focus();
        say(text.writeFirst, "error");
        return;
      }
      busy = true;
      lock(true);
      say(text.sending);
      try {
        await desk.feedback(box.value);
        env.storage.remove(key);
        box.value = "";
        say(text.sent(timeOf(lang, Date.now())), "done");
      } catch (error) {
        say(text.failed(messageOf(error)), "error");
      } finally {
        busy = false;
        lock(false);
      }
    };
    button.addEventListener("click", () => void submit());
    form.addEventListener("keydown", (event) => {
      if (event.key === "Enter" && (event.ctrlKey || event.metaKey)) {
        event.preventDefault();
        void submit();
      }
    });
  };

  const start = (): void => {
    const deck =
      doc.querySelector("main.deck") ?? fail('the page needs <main class="deck"> with a <section class="slide"> for each slide');
    const slides = [...deck.children] as HTMLElement[];
    const stray = slides.find((element) => !element.matches("section.slide"));
    if (stray !== undefined) {
      fail(`main.deck holds only section.slide elements, not <${stray.tagName.toLowerCase()}>`);
    }
    const last = slides.length - 1;
    const final = slides[last] ?? fail("main.deck has no section.slide");
    const counts = stepCounts(slides);
    const feedback = deck.querySelectorAll("[data-feedback]");
    if (feedback.length > 1) {
      fail("only one slide is the feedback slide (data-feedback)");
    }
    if (feedback.length === 1 && feedback[0] !== final) {
      fail("data-feedback goes on the last section.slide: the feedback slide ends the deck");
    }
    drawChapters(slides);
    if (feedback.length === 1) {
      const desk =
        win.desk ??
        fail("load /plugins/shell/static/sdk.js before /plugins/shell/static/kit/present.js: the feedback slide sends through it");
      const mount = (context: DeskContext): void => {
        if (context.mode !== "share" && context.kind !== "presentation") {
          fail(`report ${desk.reportId ?? ""} is a ${context.kind ?? "shared"} report; a presentation needs a presentation report`);
        }
        if (context.mode === "control") {
          drawFeedback(desk, final);
        }
      };
      void desk.ready.then(mount, () => undefined);
    }

    let index = -1;
    let step = 0;
    const progress = make(doc, "div", "present-progress");
    const notes = make(doc, "div", "present-notes");
    notes.hidden = true;
    doc.body.append(progress, notes);

    const emit = (slide: HTMLElement, name: string, detail: Readonly<Record<string, number>>): void => {
      slide.dispatchEvent(new win.CustomEvent(name, { bubbles: true, detail }));
    };
    const showSteps = (slide: HTMLElement, upTo: number): void => {
      for (const element of slide.querySelectorAll("[data-step]")) {
        element.toggleAttribute("data-shown", Number(element.getAttribute("data-step")) <= upTo);
      }
      let focusing = false;
      for (const element of slide.querySelectorAll("[data-focus]")) {
        const steps = (element.getAttribute("data-focus") ?? "").trim().split(/\s+/).map(Number);
        const focused = steps.includes(upTo);
        element.toggleAttribute("data-focused", focused);
        focusing ||= focused;
      }
      slide.toggleAttribute("data-focusing", focusing);
    };
    const fillNotes = (): void => {
      const aside = slides[index]?.querySelector("aside.notes");
      notes.replaceChildren(...(aside ? aside.cloneNode(true).childNodes : [doc.createTextNode(text.noNotes)]));
    };

    const go = (to: number, toStep: number): void => {
      const target = Math.min(Math.max(Math.trunc(to), 0), last);
      const slide = slides[target];
      if (slide === undefined) {
        return;
      }
      const at = Math.min(Math.max(Math.trunc(toStep), 0), counts[target] ?? 0);
      if (target === index && at === step) {
        return;
      }
      if (target !== index) {
        const leaving = slides[index];
        if (leaving !== undefined) {
          leaving.removeAttribute("data-current");
          emit(leaving, "slideleave", { slide: index + 1 });
        }
        slide.setAttribute("data-entering", "");
        showSteps(slide, at);
        void slide.offsetWidth;
        slide.removeAttribute("data-entering");
        slide.setAttribute("data-current", "");
        index = target;
        step = at;
        emit(slide, "slideenter", { slide: target + 1, step: at });
      } else {
        showSteps(slide, at);
        step = at;
      }
      emit(slide, "stepenter", { slide: target + 1, step: at });
      progress.style.transform = `scaleX(${(index + 1) / slides.length})`;
      if (!notes.hidden) {
        fillNotes();
      }
      win.history.replaceState(win.history.state, "", `#${index + 1}`);
    };

    const next = (): void => {
      if (step < (counts[index] ?? 0)) {
        go(index, step + 1);
      } else if (index < last) {
        go(index + 1, 0);
      }
    };
    const prev = (): void => {
      if (step > 0) {
        go(index, step - 1);
      } else if (index > 0) {
        go(index - 1, counts[index - 1] ?? 0);
      }
    };
    const toggleNotes = (): void => {
      notes.hidden = !notes.hidden;
      if (!notes.hidden) {
        fillNotes();
      }
    };
    const toggleFullscreen = (): void => {
      const done = doc.fullscreenElement === null ? doc.documentElement.requestFullscreen() : doc.exitFullscreen();
      done.catch((error: unknown) => win.console.error(`Presentation kit: full screen failed: ${messageOf(error)}`));
    };

    const keys = new Map<string, () => void>([
      ["ArrowRight", next],
      ["ArrowDown", next],
      ["PageDown", next],
      [" ", next],
      ["Enter", next],
      ["ArrowLeft", prev],
      ["ArrowUp", prev],
      ["PageUp", prev],
      ["Home", () => go(0, 0)],
      ["End", () => go(last, counts[last] ?? 0)],
      ["n", toggleNotes],
      ["N", toggleNotes],
      ["f", toggleFullscreen],
      ["F", toggleFullscreen],
    ]);
    doc.addEventListener("keydown", (event) => {
      if (event.defaultPrevented || event.isComposing || event.altKey || event.ctrlKey || event.metaKey) {
        return;
      }
      const target = event.target instanceof win.Element ? event.target : null;
      if (target?.closest(TYPING)) {
        return;
      }
      if ((event.key === " " || event.key === "Enter") && target?.closest(PRESSABLE)) {
        return;
      }
      const act = event.key === " " && event.shiftKey ? prev : keys.get(event.key);
      if (act === undefined) {
        return;
      }
      event.preventDefault();
      act();
    });

    let press: Press | null = null;
    doc.addEventListener("pointerdown", (event) => {
      press = null;
      const target = event.target instanceof win.Element ? event.target : null;
      const own = `${TYPING}, ${PRESSABLE}, .present-notes, .present-feedback`;
      if (!event.isPrimary || event.button !== 0 || target?.closest(own)) {
        return;
      }
      press = { x: event.clientX, y: event.clientY, mouse: event.pointerType === "mouse", focused: doc.hasFocus() };
    });
    doc.addEventListener("pointercancel", () => {
      press = null;
    });
    doc.addEventListener("pointerup", (event) => {
      const from = press;
      press = null;
      if (from === null || !event.isPrimary) {
        return;
      }
      const dx = event.clientX - from.x;
      const dy = event.clientY - from.y;
      if (!from.mouse && Math.abs(dx) > 50 && Math.abs(dx) > 2 * Math.abs(dy)) {
        if (dx < 0) {
          next();
        } else {
          prev();
        }
        return;
      }
      if (Math.hypot(dx, dy) > 10 || !from.focused || String(win.getSelection() ?? "").trim() !== "") {
        return;
      }
      if (event.clientX < win.innerWidth / 3) {
        prev();
      } else {
        next();
      }
    });

    const fit = (): void => {
      const scale = Math.min(win.innerWidth / WIDTH, win.innerHeight / HEIGHT);
      doc.documentElement.style.setProperty("--deck-scale", String(scale));
    };
    win.addEventListener("resize", fit);
    fit();

    const addressed = (): number | null => {
      const n = Number(win.location.hash.slice(1));
      return Number.isInteger(n) && n >= 1 && n <= slides.length ? n - 1 : null;
    };
    win.addEventListener("hashchange", () => {
      const target = addressed();
      if (target !== null) {
        go(target, counts[target] ?? 0);
      }
    });
    const first = addressed();
    go(first ?? 0, first === null ? 0 : (counts[first] ?? 0));

    win.present = Object.freeze({ next, prev, go: (slide: number, slideStep = 0) => go(slide - 1, slideStep) });
  };

  whenParsed(doc, start);
};
