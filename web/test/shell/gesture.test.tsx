import { cleanup, render } from "@testing-library/react";
import { afterEach, describe, expect, it } from "vitest";
import { swipeOwner, swipeStep } from "../../src/shell/gesture.ts";

afterEach(cleanup);

const Fixture = () => (
  <div data-boundary="">
    <p data-plain="">plain text</p>
    <input data-case="input" />
    <textarea data-case="textarea" />
    <select data-case="select" />
    <div contentEditable suppressContentEditableWarning data-case="editable">
      edit
    </div>
    <div contentEditable={false} data-case="not-editable">
      fixed
    </div>
    <div data-interactive="">
      <span data-case="interactive">full screen dag</span>
    </div>
    <div className="flexlayout__tabset_tabbar_outer">
      <span data-case="tabbar">tab</span>
    </div>
    <div className="react-flow">
      <span data-case="react-flow">node</span>
    </div>
    <div className="xterm">
      <span data-case="xterm">$</span>
    </div>
    <pre style={{ overflowX: "auto" }} data-wide="">
      <code data-case="code">a very long line</code>
    </pre>
    <pre style={{ overflowX: "hidden" }} data-clipped="">
      <code data-case="clipped">a clipped line</code>
    </pre>
  </div>
);

const widen = (element: Element | null): void => {
  if (element === null) {
    throw new Error("missing fixture element");
  }
  Object.defineProperty(element, "scrollWidth", { value: 1792 });
  Object.defineProperty(element, "clientWidth", { value: 364 });
};

describe("f_7_gesture", () => {
  it("f_7_swipes_starting_on_interactive_or_sideways_scrolling_content_stay_inside", () => {
    const { container } = render(<Fixture />);
    const boundary = container.querySelector("[data-boundary]");
    if (boundary === null) {
      throw new Error("missing boundary");
    }
    widen(container.querySelector("[data-wide]"));
    widen(container.querySelector("[data-clipped]"));
    const owner = (name: string): Element | null => {
      const target = container.querySelector(`[data-case="${name}"]`);
      if (target === null) {
        throw new Error(`missing case ${name}`);
      }
      return swipeOwner(target, boundary);
    };
    for (const name of ["input", "textarea", "select", "editable", "interactive", "tabbar", "react-flow", "xterm", "code"]) {
      expect(owner(name), name).not.toBeNull();
    }
    expect(owner("not-editable")).toBeNull();
    expect(owner("clipped")).toBeNull();
    const plain = container.querySelector("[data-plain]");
    expect(plain === null ? "missing" : swipeOwner(plain, boundary)).toBeNull();
  });

  it("f_7_swipe_needs_a_mostly_horizontal_move_of_50_px", () => {
    expect(swipeStep(-60, 10)).toBe(1);
    expect(swipeStep(60, 10)).toBe(-1);
    expect(swipeStep(-49, 0)).toBe(0);
    expect(swipeStep(-60, 30)).toBe(0);
    expect(swipeStep(-61, 30)).toBe(1);
  });
});
