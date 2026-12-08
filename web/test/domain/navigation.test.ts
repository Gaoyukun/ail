import { describe, expect, it } from "vitest";
import { z } from "zod";
import {
  checkViewTarget,
  formatViewHash,
  itemKeyOf,
  parseViewHash,
  placeKey,
  placeOf,
  remountsOn,
} from "../../src/domain/navigation.ts";
import type { ReportKind, ViewTarget } from "../../src/domain/navigation.ts";
import { createRouteStore } from "../../src/domain/route-store.ts";
import { readContract } from "../support/contracts.ts";
import { createFakePlatform, eventsOf } from "../support/platform.ts";

const Target = z.record(z.string(), z.unknown());

const Contract = z.strictObject({
  version: z.literal(1),
  format_cases: z.array(z.strictObject({ id: z.string(), target: Target, hash: z.string() })),
  parse_cases: z.array(
    z.strictObject({
      id: z.string(),
      hash: z.string(),
      target: Target.nullable().optional(),
      canonical: z.string().optional(),
      error: z.literal("invalid").optional(),
    }),
  ),
  open_cases: z.array(
    z.strictObject({
      id: z.string(),
      target: z.unknown(),
      hash: z.string().optional(),
      throws: z.literal("TypeError").optional(),
    }),
  ),
  identity_cases: z.array(
    z.strictObject({
      id: z.string(),
      report_kinds: z.record(z.string(), z.enum(["review", "presentation"])).optional(),
      a: Target,
      b: Target,
      same_tab: z.boolean(),
      remount: z.boolean().optional(),
      same_sub_tab: z.boolean().optional(),
    }),
  ),
});

const kindIn =
  (kinds: Readonly<Record<string, ReportKind>> | undefined) =>
  (target: ViewTarget): ReportKind | null => {
    if (target.view !== "report") {
      return null;
    }
    const kind = kinds?.[target.report_id];
    if (kind === undefined) {
      throw new Error(`the case gives no kind for ${target.report_id}`);
    }
    return kind;
  };

describe("contract_web_navigation", () => {
  const contract = readContract("web/navigation.yaml", Contract);

  for (const item of contract.format_cases) {
    it(`contract_web_navigation_format_${item.id}`, () => {
      expect(formatViewHash(checkViewTarget(item.target))).toBe(item.hash);
    });
  }

  for (const item of contract.parse_cases) {
    it(`contract_web_navigation_parse_${item.id}`, () => {
      const parsed = parseViewHash(item.hash);
      if (item.error === "invalid") {
        expect(parsed).toEqual({ kind: "invalid", hash: item.hash });
        return;
      }
      if (item.target === null) {
        expect(parsed).toEqual({ kind: "none" });
        return;
      }
      expect(parsed).toEqual({ kind: "target", target: item.target, hash: item.canonical ?? item.hash });
    });
  }

  for (const item of contract.open_cases) {
    it(`contract_web_navigation_open_${item.id}`, () => {
      const fake = createFakePlatform({ hash: "#view=journal" });
      const route = createRouteStore(fake.platform);
      let notified = 0;
      const off = route.subscribe(() => {
        notified += 1;
      });
      if (item.throws === "TypeError") {
        expect(() => route.navigate(item.target)).toThrow(TypeError);
        expect(fake.hash.read()).toBe("#view=journal");
        expect(notified).toBe(0);
      } else {
        route.navigate(item.target);
        expect(fake.hash.read()).toBe(item.hash);
        expect(notified).toBe(1);
        expect(route.getState()).toEqual({ kind: "target", target: item.target, hash: item.hash });
      }
      off();
    });
  }

  for (const item of contract.identity_cases) {
    it(`contract_web_navigation_identity_${item.id}`, () => {
      const kind = kindIn(item.report_kinds);
      const a = checkViewTarget(item.a);
      const b = checkViewTarget(item.b);
      const sameTab = placeKey(placeOf(a, kind(a))) === placeKey(placeOf(b, kind(b)));
      expect(sameTab).toBe(item.same_tab);
      expect(placeKey(placeOf(b, kind(b))) === placeKey(placeOf(a, kind(a)))).toBe(item.same_tab);
      if (item.remount !== undefined) {
        expect(remountsOn(a, b)).toBe(item.remount);
        expect(remountsOn(b, a)).toBe(item.remount);
      }
      if (item.same_sub_tab !== undefined) {
        expect(itemKeyOf(a) === itemKeyOf(b)).toBe(item.same_sub_tab);
      }
    });
  }

  it("contract_web_navigation_parse_invalid_is_logged_once", () => {
    const fake = createFakePlatform({ hash: "#view=board" });
    const route = createRouteStore(fake.platform);
    expect(route.getState()).toEqual({ kind: "invalid", hash: "#view=board" });
    expect(route.getState()).toEqual({ kind: "invalid", hash: "#view=board" });
    expect(eventsOf(fake.logs(), "navigation.invalid_target")).toEqual([
      { level: "warn", event: "navigation.invalid_target", fields: { hash: "#view=board" } },
    ]);
    fake.hash.visit("#view=config");
    expect(route.getState()).toEqual({ kind: "target", target: { view: "config" }, hash: "#view=config" });
  });
});
