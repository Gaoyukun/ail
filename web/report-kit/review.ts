import type { Desk, DeskContext } from "./desk.ts";
import { alertPage, make, messageOf, timeOf, whenParsed } from "./page.ts";
import type { KitEnv, PageWindow } from "./page.ts";
import { applySkin } from "./skin.ts";
import { FOR_AGENT, REVIEW_WORDS } from "./words.ts";

const ID = /^[A-Za-z0-9_-]{1,40}$/;
const FIELD =
  "input:not([type=radio], [type=file], [type=button], [type=submit], [type=reset], [type=image]), select, textarea";

type FieldElement = HTMLInputElement | HTMLSelectElement | HTMLTextAreaElement;
type FieldState = boolean | string | readonly string[];
type Settled = "answered" | "skipped" | "withdrawn";

interface Choice {
  readonly label: HTMLElement;
  readonly value: string;
  readonly name: string;
  readonly recommended: boolean;
}

interface Field {
  readonly element: FieldElement;
  readonly name: string;
  readonly initial: string;
}

interface Question {
  readonly id: string;
  readonly section: HTMLElement;
  readonly heading: HTMLElement;
  readonly title: string;
  readonly choices: readonly Choice[];
  readonly multiple: boolean;
  readonly fields: readonly Field[];
}

interface Drawn extends Question {
  readonly inputs: readonly HTMLInputElement[];
  readonly note: HTMLTextAreaElement;
}

interface Form {
  readonly chosen: Readonly<Record<string, readonly string[]>>;
  readonly notes: Readonly<Record<string, string>>;
  readonly answers: Readonly<Record<string, Readonly<Record<string, FieldState>>>>;
  readonly comment: string;
}

type Loose = Readonly<Record<string, unknown>>;

const loose = (value: unknown): Loose =>
  typeof value === "object" && value !== null && !Array.isArray(value) ? (value as Loose) : {};

const words = (element: Element): string => (element.textContent ?? "").replace(/\s+/g, " ").trim();

const fieldOf = (win: PageWindow, element: Element): FieldElement | null =>
  (element instanceof win.HTMLInputElement ||
    element instanceof win.HTMLSelectElement ||
    element instanceof win.HTMLTextAreaElement) &&
  element.matches(FIELD)
    ? element
    : null;

const stateOf = (element: FieldElement): FieldState => {
  if (element.tagName === "SELECT") {
    return [...(element as HTMLSelectElement).selectedOptions].map((option) => option.value);
  }
  if (element.type === "checkbox") {
    return (element as HTMLInputElement).checked;
  }
  return element.value;
};

const setState = (element: FieldElement, state: unknown, name: string): void => {
  if (element.tagName === "SELECT") {
    if (!Array.isArray(state)) {
      throw new Error(`Review kit: the saved draft gives the select ${name} ${JSON.stringify(state)}, not a list`);
    }
    for (const option of (element as HTMLSelectElement).options) {
      option.selected = state.includes(option.value);
    }
  } else if (element.type === "checkbox") {
    if (typeof state !== "boolean") {
      throw new Error(`Review kit: the saved draft gives the checkbox ${name} ${JSON.stringify(state)}, not true or false`);
    }
    (element as HTMLInputElement).checked = state;
  } else {
    if (typeof state !== "string") {
      throw new Error(`Review kit: the saved draft gives the field ${name} ${JSON.stringify(state)}, not a text`);
    }
    element.value = state;
  }
};

const said = (element: FieldElement): string => {
  if (element.tagName === "SELECT") {
    return [...(element as HTMLSelectElement).selectedOptions].map(words).join(FOR_AGENT.listSep);
  }
  if (element.type === "checkbox") {
    return (element as HTMLInputElement).checked ? FOR_AGENT.yes : FOR_AGENT.no;
  }
  return element.value.trim();
};

export const startReview = (env: KitEnv): void => {
  const win = env.window;
  const doc = win.document;
  const lang = applySkin(win, env.icon);
  const text = REVIEW_WORDS[lang];

  const fail = (message: string): never => {
    alertPage(doc, `Review kit: ${message}`);
    throw new Error(`Review kit: ${message}`);
  };

  const questionsOf = (main: Element): Question[] => {
    const sections = [...main.querySelectorAll<HTMLElement>(":scope > section.question")];
    if (sections.length === 0) {
      fail("a review asks at least one section.question");
    }
    const seen = new Set<string>();
    return sections.map((section, index) => {
      const id = section.dataset["id"] ?? "";
      if (!ID.test(id)) {
        fail(`question ${index + 1}: data-id must be a short name of letters, digits, - and _`);
      }
      if (seen.has(id)) {
        fail(`question ${index + 1}: another question already has data-id="${id}"`);
      }
      seen.add(id);
      const heading =
        section.querySelector<HTMLElement>(":scope > h2") ??
        fail(`question ${id}: put the question in an h2 right inside its section`);
      const groups = section.querySelectorAll(".choices");
      if (groups.length > 1) {
        fail(`question ${id}: one .choices per question`);
      }
      const group = groups[0];
      const labels = group === undefined ? [] : [...group.children];
      const stray = labels.some((label) => label.tagName !== "LABEL" || !label.getAttribute("data-value"));
      if (group !== undefined && (labels.length === 0 || stray)) {
        fail(`question ${id}: .choices holds only <label data-value="…"> elements`);
      }
      const choices = labels.map((label): Choice => {
        const copy = label.cloneNode(true) as Element;
        copy.querySelectorAll("small, svg").forEach((element) => element.remove());
        const value = label.getAttribute("data-value") ?? "";
        const recommended = label.hasAttribute("data-recommended");
        return { label: label as HTMLElement, value, name: words(copy) || value, recommended };
      });
      if (new Set(choices.map((choice) => choice.value)).size !== choices.length) {
        fail(`question ${id}: two choices share a data-value`);
      }
      const multiple = group?.hasAttribute("data-multiple") ?? false;
      if (!multiple && choices.filter((choice) => choice.recommended).length > 1) {
        fail(`question ${id}: recommend one choice, or mark its .choices data-multiple`);
      }
      const names = new Set<string>();
      const fields = [...section.querySelectorAll("[data-answer]")].map((element): Field => {
        const field =
          fieldOf(win, element) ??
          fail(`question ${id}: data-answer goes on an input, select or textarea; choices go in .choices`);
        const name = (element.getAttribute("data-answer") ?? "").trim();
        if (name === "") {
          fail(`question ${id}: data-answer needs a name, the one the reply shows`);
        }
        if (names.has(name)) {
          fail(`question ${id}: two fields share data-answer="${name}"`);
        }
        names.add(name);
        return { element: field, name, initial: JSON.stringify(stateOf(field)) };
      });
      return { id, section, heading, title: words(heading), choices, multiple, fields };
    });
  };

  const start = (): void => {
    const desk: Desk = win.desk ?? fail("load /plugins/shell/static/sdk.js before /plugins/shell/static/kit/review.js");
    const main = doc.querySelector("main.review") ?? fail('the page needs <main class="review">');
    if (main.querySelector(":scope > header.review-head > h1") === null) {
      fail('main.review begins with <header class="review-head"> holding the h1 and p.review-ask');
    }
    const parsed = questionsOf(main);
    const inside = parsed.reduce((count, question) => count + question.fields.length, 0);
    if (doc.querySelectorAll("[data-answer]").length !== inside) {
      fail("data-answer fields go inside a section.question");
    }

    const questions: Drawn[] = parsed.map((question, index) => {
      question.heading.prepend(make(doc, "span", "review-number", `Q${index + 1}`));
      const inputs = question.choices.map((choice) => {
        const input = doc.createElement("input");
        input.type = question.multiple ? "checkbox" : "radio";
        input.name = `review-${question.id}`;
        input.value = choice.value;
        const body = make(doc, "span", "review-choice-text");
        body.append(...choice.label.childNodes);
        choice.label.append(input, body);
        if (choice.recommended) {
          choice.label.append(make(doc, "span", "review-recommended", text.recommended));
        }
        return input;
      });
      const note = make(doc, "textarea", "review-note");
      note.rows = 2;
      note.placeholder = question.choices.length > 0 || question.fields.length > 0 ? text.note : text.answer;
      question.section.append(note);
      return { ...question, inputs, note };
    });

    const composer = make(doc, "div", "review-composer");
    const progress = make(doc, "div", "review-progress");
    const comment = make(doc, "textarea", "review-comment");
    comment.rows = 2;
    comment.placeholder = text.comment;
    const skipButton = make(doc, "button", "review-skip", text.skip);
    skipButton.type = "button";
    skipButton.title = text.skipTitle;
    const submitButton = make(doc, "button", "review-submit", text.submit);
    submitButton.type = "button";
    const status = make(doc, "div", "review-status");
    status.setAttribute("role", "status");
    const buttons = make(doc, "div", "review-buttons");
    buttons.append(skipButton, submitButton);
    composer.append(progress, comment, buttons, status);

    const chosen = new Map<string, string>();
    let held: Form | null = null;
    let busy = false;
    let draftKey: string | null = null;
    let docked: { readonly element: HTMLElement; readonly observer: ResizeObserver } | null = null;

    const dock = (element: HTMLElement | null): void => {
      if (docked !== null) {
        docked.observer.disconnect();
        docked.element.remove();
        doc.body.style.paddingBottom = "";
      }
      if (element === null) {
        docked = null;
        return;
      }
      doc.body.append(element);
      const observer = new win.ResizeObserver(() => {
        doc.body.style.paddingBottom = `${element.offsetHeight + 24}px`;
      });
      observer.observe(element);
      docked = { element, observer };
    };

    const answered = (question: Drawn): boolean =>
      question.inputs.some((input) => input.checked) ||
      question.fields.some((field) => JSON.stringify(stateOf(field.element)) !== field.initial) ||
      question.note.value.trim() !== "";

    const form = (): Form => ({
      chosen: Object.fromEntries(
        questions.map((question) => [question.id, question.inputs.filter((input) => input.checked).map((input) => input.value)]),
      ),
      notes: Object.fromEntries(questions.map((question) => [question.id, question.note.value])),
      answers: Object.fromEntries(
        questions.map((question) => [
          question.id,
          Object.fromEntries(question.fields.map((field) => [field.name, stateOf(field.element)])),
        ]),
      ),
      comment: comment.value,
    });

    const mark = (): void => {
      for (const question of questions) {
        if (question.inputs.length === 0) {
          continue;
        }
        const values = question.inputs.filter((input) => input.checked).map((input) => input.value);
        const key = values.join(" ");
        if (chosen.get(question.id) === key) {
          continue;
        }
        chosen.set(question.id, key);
        if (key === "") {
          question.section.removeAttribute("data-chosen");
        } else {
          question.section.setAttribute("data-chosen", key);
        }
        const detail = { id: question.id, values };
        question.section.dispatchEvent(new win.CustomEvent("choicechange", { bubbles: true, detail }));
      }
      progress.style.transform = `scaleX(${questions.filter(answered).length / questions.length})`;
    };

    const say = (message: string, kind = ""): void => {
      status.textContent = message;
      status.dataset["kind"] = kind;
    };

    const lock = (off: boolean): void => {
      for (const question of questions) {
        for (const input of question.inputs) {
          input.disabled = off;
        }
        question.note.disabled = off;
      }
      comment.disabled = off;
      skipButton.disabled = off;
      submitButton.disabled = off;
    };

    const settle = (state: Settled | null, at: number | null, reason: string | null): void => {
      held = form();
      lock(true);
      for (const question of questions) {
        for (const field of question.fields) {
          field.element.disabled = true;
        }
      }
      if (state === null) {
        dock(null);
        return;
      }
      const banner = make(
        doc,
        "div",
        "review-banner",
        state === "withdrawn" ? text.withdrawn(reason) : text[state](at === null ? null : timeOf(lang, at)),
      );
      banner.dataset["state"] = state;
      banner.setAttribute("role", "status");
      dock(banner);
    };

    const guard = (event: Event): void => {
      const sent = held;
      if (sent === null) {
        return;
      }
      for (const question of questions) {
        const field = question.fields.find((item) => item.element === event.target);
        if (field === undefined) {
          continue;
        }
        const value = sent.answers[question.id]?.[field.name];
        if (JSON.stringify(stateOf(field.element)) !== JSON.stringify(value)) {
          setState(field.element, value, field.name);
          win.queueMicrotask(() => field.element.dispatchEvent(new win.Event("change", { bubbles: true })));
        }
        return;
      }
    };

    const save = (): void => {
      mark();
      if (draftKey !== null && held === null) {
        env.storage.set(draftKey, JSON.stringify(form()));
      }
    };

    const restore = (key: string): void => {
      const saved = env.storage.get(key);
      if (saved === null) {
        return;
      }
      const draft = loose(JSON.parse(saved));
      const chosenSaved = loose(draft["chosen"]);
      const notes = loose(draft["notes"]);
      const answers = loose(draft["answers"]);
      for (const question of questions) {
        const values: unknown = chosenSaved[question.id];
        for (const input of question.inputs) {
          input.checked = Array.isArray(values) && values.includes(input.value);
        }
        const note = notes[question.id];
        question.note.value = typeof note === "string" ? note : "";
        const states = loose(answers[question.id]);
        for (const field of question.fields) {
          if (field.name in states) {
            setState(field.element, states[field.name], field.name);
            field.element.dispatchEvent(new win.Event("change", { bubbles: true }));
          }
        }
      }
      const overall = draft["comment"];
      comment.value = typeof overall === "string" ? overall : "";
    };

    const compose = (): string => {
      const blocks = questions.map((question, index) => {
        const lines = [`Q${index + 1} ${question.title}`];
        if (question.choices.length > 0) {
          const picked = question.choices
            .filter((_, at) => question.inputs[at]?.checked === true)
            .map((choice) => choice.name);
          const value = picked.length > 0 ? picked.join(FOR_AGENT.listSep) : FOR_AGENT.none;
          lines.push(FOR_AGENT.line(FOR_AGENT.picked, value));
        }
        for (const field of question.fields) {
          lines.push(FOR_AGENT.line(field.name, said(field.element) || FOR_AGENT.unfilled));
        }
        const open = question.choices.length === 0 && question.fields.length === 0;
        const note = question.note.value.trim();
        if (note !== "") {
          lines.push(FOR_AGENT.line(open ? FOR_AGENT.answer : FOR_AGENT.note, note));
        } else if (open) {
          lines.push(FOR_AGENT.line(FOR_AGENT.answer, FOR_AGENT.unanswered));
        }
        return lines.join("\n");
      });
      const overall = comment.value.trim();
      if (overall !== "") {
        blocks.push(FOR_AGENT.line(FOR_AGENT.overall, overall));
      }
      return blocks.join("\n\n");
    };

    const send = async (skip: boolean): Promise<void> => {
      const key = draftKey;
      if (busy || key === null) {
        return;
      }
      busy = true;
      held = form();
      lock(true);
      say(text.sending);
      try {
        if (skip) {
          await desk.skip(comment.value);
        } else {
          await desk.answer(compose());
        }
        env.storage.remove(key);
        draftKey = null;
        settle(skip ? "skipped" : "answered", Date.now(), null);
      } catch (error) {
        held = null;
        lock(false);
        say(text.failed(messageOf(error)), "error");
      } finally {
        busy = false;
      }
    };

    const submit = (): void => {
      if (busy || draftKey === null) {
        return;
      }
      if (!questions.some(answered) && comment.value.trim() === "") {
        say(text.answerFirst, "error");
        return;
      }
      void send(false);
    };

    const open = (key: string): void => {
      restore(key);
      draftKey = key;
      lock(false);
      dock(composer);
      mark();
    };

    const settled = (context: DeskContext): void => {
      if (context.mode !== "share" && context.kind !== "review") {
        fail(`report ${desk.reportId ?? ""} is a ${context.kind ?? "shared"} report; a review page needs a review report`);
      }
      if (context.mode === "control" && context.state === "waiting") {
        open(`ail.review.draft.v1:${desk.reportId ?? ""}:${desk.version ?? ""}`);
        return;
      }
      const state = context.state === "waiting" ? null : context.state;
      settle(state, context.resolvedAt, context.withdrawnReason);
    };

    main.addEventListener("input", guard, true);
    main.addEventListener("input", save);
    comment.addEventListener("input", save);
    for (const question of questions) {
      for (const input of question.inputs) {
        let was = false;
        input.parentElement?.addEventListener("pointerdown", () => {
          was = input.checked;
        });
        input.addEventListener("click", () => {
          if (!question.multiple && was) {
            input.checked = false;
          }
          was = false;
          save();
        });
      }
    }
    submitButton.addEventListener("click", submit);
    skipButton.addEventListener("click", () => void send(true));
    doc.addEventListener("keydown", (event) => {
      if (event.key === "Enter" && (event.ctrlKey || event.metaKey) && draftKey !== null) {
        event.preventDefault();
        submit();
      }
    });

    lock(true);
    mark();
    void desk.ready.then(settled, () => settle(null, null, null));
  };

  whenParsed(doc, start);
};
