import { ok } from "node:assert/strict";
import { boxOf } from "./drive.ts";
import type { Page } from "./page.ts";

export const tabsetsOf = (marker: string): string =>
  `[...document.querySelectorAll(".flexlayout__tabset")].filter((tabset) => tabset.querySelector(${JSON.stringify(marker)})).length`;

export const contentOf = (marker: string): string =>
  `[...document.querySelectorAll(".flexlayout__tabset")].find((tabset) => tabset.querySelector(${JSON.stringify(marker)})).querySelector(".flexlayout__tabset_content")`;

export const widthOf = async (page: Page, selector: string): Promise<number> => (await boxOf(page, selector)).width;

export const near = (actual: number, expected: number, what: string): void => {
  ok(Math.abs(actual - expected) <= 2, `${what}: ${actual} is not ${expected}`);
};
