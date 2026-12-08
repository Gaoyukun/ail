import { describe, expect, it } from "vitest";
import type { GoalDetail } from "../../../src/domain/model.ts";
import {
  LOOKS,
  LOOK_OF,
  NO_BADGE,
  allFolds,
  asking,
  badgeOf,
  buildGraph,
  causeChain,
  foldKey,
  indexReports,
  layeredRows,
  summaryId,
  toggleFold,
} from "../../../src/views/goal/graph.ts";
import type { GraphModel, SummaryNode } from "../../../src/views/goal/graph.ts";
import { CARD_PAD, INDENT, MIN_CARD_WIDTH, TASK_WIDTH, placeMap } from "../../../src/views/goal/layout.ts";
import { goal, report, workflow } from "./fixtures.ts";

const none = (): ReadonlySet<string> => new Set();

const ROOT_EXECUTE = "goal/execute";

const ids = (model: GraphModel): string[] => model.nodes.map((node) => node.id);

const edgeIds = (model: GraphModel): string[] => model.edges.map((edge) => edge.id).sort();

const summaries = (model: GraphModel): SummaryNode[] => model.nodes.filter((node): node is SummaryNode => node.kind === "summary");

const finishedPair = (): Pick<GoalDetail, "workflows" | "edges"> =>
  goal({
    workflows: [
      workflow("w1", { state: "done", created_at: 1 }),
      workflow("w1a", { state: "done", parent_workflow_id: "w1", created_at: 2 }),
      workflow("w2", { state: "terminated", created_at: 3 }),
      workflow("w3", { state: "running", created_at: 4 }),
    ],
    edges: [
      { kind: "depends_on", from: "w1", to: "w3" },
      { kind: "depends_on", from: "w2", to: "w3" },
      { kind: "basis", from: "w1a", to: "w3" },
    ],
  });

describe("f_9_goal_graph", () => {
  it("f_9_a_single_finished_branch_is_not_folded", () => {
    const model = buildGraph(
      goal({ workflows: [workflow("w1", { state: "done", created_at: 1 }), workflow("w2", { state: "running", created_at: 2 })] }),
      none(),
    );
    expect(ids(model)).toEqual(["w1", "w2"]);
    expect(summaries(model)).toEqual([]);
  });

  it("f_9_two_finished_branches_fold_into_one_summary_with_terminal_counts", () => {
    const model = buildGraph(finishedPair(), none());
    expect(ids(model)).toEqual(["w3", summaryId(ROOT_EXECUTE)]);
    const [summary] = summaries(model);
    expect(summary).toMatchObject({
      fold: ROOT_EXECUTE,
      parent: null,
      graph: "execute",
      branches: 2,
      done: 2,
      terminated: 1,
      members: ["w1", "w1a", "w2"],
      expanded: false,
    });
  });

  it("f_9_edges_into_folded_nodes_rewire_to_the_summary_and_dedupe", () => {
    const model = buildGraph(finishedPair(), none());
    expect(edgeIds(model)).toEqual(["basis:fold:goal/execute->w3", "depends_on:fold:goal/execute->w3"]);
  });

  it("f_9_clicking_a_summary_expands_it_and_clicking_again_collapses_it", () => {
    const opened = toggleFold(none(), ROOT_EXECUTE);
    const expanded = buildGraph(finishedPair(), opened);
    expect(ids(expanded)).toEqual(["w1", "w1a", "w2", "w3", summaryId(ROOT_EXECUTE)]);
    expect(summaries(expanded)[0]?.expanded).toBe(true);
    expect(edgeIds(expanded)).toEqual(["basis:w1a->w3", "contains:w1->w1a", "depends_on:w1->w3", "depends_on:w2->w3"]);
    const closed = toggleFold(opened, ROOT_EXECUTE);
    expect(closed.has(ROOT_EXECUTE)).toBe(false);
    expect(ids(buildGraph(finishedPair(), closed))).toEqual(["w3", summaryId(ROOT_EXECUTE)]);
  });

  it("f_9_finished_children_fold_under_their_parent_in_their_own_lane", () => {
    const model = buildGraph(
      goal({
        kind: "Epic",
        workflows: [
          workflow("arch", { role_class: "architect", graph: "explore", state: "running", created_at: 1 }),
          workflow("c1", { parent_workflow_id: "arch", state: "done", created_at: 2 }),
          workflow("c2", { parent_workflow_id: "arch", state: "done", created_at: 3 }),
          workflow("c3", { parent_workflow_id: "arch", state: "running", created_at: 4 }),
        ],
      }),
      none(),
    );
    expect(ids(model)).toEqual(["arch", "c3", summaryId(foldKey("arch", "execute"))]);
    expect(summaries(model)[0]).toMatchObject({ fold: "arch/execute", parent: "arch", graph: "execute", branches: 2, done: 2, terminated: 0 });
    expect(edgeIds(model)).toEqual(["contains:arch->c3", "contains:arch->fold:arch/execute"]);
  });

  it("f_9_finished_branches_fold_per_lane_and_a_lone_one_stays", () => {
    const model = buildGraph(
      goal({
        workflows: [
          workflow("e1", { graph: "explore", state: "done", created_at: 1 }),
          workflow("e2", { graph: "explore", state: "done", created_at: 2 }),
          workflow("x1", { state: "done", created_at: 3 }),
          workflow("x2", { state: "running", created_at: 4 }),
        ],
      }),
      none(),
    );
    expect(ids(model)).toEqual(["x1", "x2", summaryId(foldKey(null, "explore"))]);
    expect(summaries(model)).toEqual([expect.objectContaining({ fold: "goal/explore", graph: "explore", branches: 2, members: ["e1", "e2"] })]);
  });

  it("f_9_lane_counts_include_the_branches_a_collapsed_summary_folds", () => {
    const detail = goal({
      workflows: [
        workflow("e1", { graph: "explore", state: "done", created_at: 1 }),
        workflow("e1a", { graph: "explore", state: "done", parent_workflow_id: "e1", created_at: 2 }),
        workflow("e2", { graph: "explore", state: "terminated", created_at: 3 }),
        workflow("x1", { state: "running", created_at: 4 }),
      ],
    });
    const counts = (expanded: ReadonlySet<string>) => placeMap(buildGraph(detail, expanded), 0).cards[0]?.bands.map((band) => [band.graph, band.count]);
    expect(counts(none())).toEqual([
      ["explore", 2],
      ["execute", 1],
    ]);
    expect(counts(toggleFold(none(), foldKey(null, "explore")))).toEqual([
      ["explore", 2],
      ["execute", 1],
    ]);
  });

  it("f_9_each_rank_stacks_from_the_lane_top_in_creation_order", () => {
    const model = buildGraph(
      goal({
        workflows: [
          workflow("w4", { state: "done", created_at: 4 }),
          workflow("w5", { state: "blocked", created_at: 5 }),
          workflow("w6", { state: "waiting", created_at: 6 }),
          workflow("w7", { state: "waiting", created_at: 7 }),
        ],
        edges: [{ kind: "depends_on", from: "w4", to: "w5" }],
      }),
      none(),
    );
    const { positions } = placeMap(model, 0);
    const at = (id: string) => positions.get(id) ?? { x: Number.NaN, y: Number.NaN };
    expect(at("w5").y).toBe(at("w4").y);
    expect(at("w5").x).toBeGreaterThan(at("w4").x);
    expect([at("w4").x, at("w6").x, at("w7").x]).toEqual([at("w4").x, at("w4").x, at("w4").x]);
    expect(at("w4").y < at("w6").y && at("w6").y < at("w7").y).toBe(true);
  });

  it("f_9_a_branch_with_an_unfinished_descendant_is_not_finished", () => {
    const model = buildGraph(
      goal({
        workflows: [
          workflow("w1", { state: "done", created_at: 1 }),
          workflow("w1a", { state: "running", parent_workflow_id: "w1", created_at: 2 }),
          workflow("w2", { state: "done", created_at: 3 }),
        ],
      }),
      none(),
    );
    expect(summaries(model)).toEqual([]);
  });

  it("f_9_the_graph_carries_all_four_edge_kinds", () => {
    const model = buildGraph(
      goal({
        kind: "Epic",
        workflows: [
          workflow("arch", { role_class: "architect", state: "running", created_at: 1 }),
          workflow("old", { parent_workflow_id: "arch", state: "terminated", replaced: true, created_at: 2 }),
          workflow("new", { parent_workflow_id: "arch", replaces_workflow_id: "old", state: "running", created_at: 3 }),
          workflow("next", { parent_workflow_id: "arch", state: "pending", created_at: 4 }),
        ],
        edges: [
          { kind: "depends_on", from: "new", to: "next" },
          { kind: "basis", from: "old", to: "next" },
        ],
      }),
      none(),
    );
    expect(new Set(model.edges.map((edge) => edge.kind))).toEqual(new Set(["contains", "depends_on", "basis", "replaces"]));
    expect(edgeIds(model)).toContain("replaces:old->new");
    expect(model.nodes.find((node) => node.id === "old")).toMatchObject({ kind: "workflow", workflow: { replaced: true } });
  });

  it("f_9_layered_rows_indent_by_containment_and_order_siblings_by_depends_on", () => {
    const model = buildGraph(
      goal({
        kind: "Epic",
        workflows: [
          workflow("arch", { role_class: "architect", graph: "explore", state: "running", created_at: 1 }),
          workflow("late", { parent_workflow_id: "arch", graph: "explore", state: "pending", created_at: 2 }),
          workflow("first", { parent_workflow_id: "arch", graph: "explore", state: "running", created_at: 3 }),
          workflow("build", { parent_workflow_id: "arch", graph: "execute", state: "pending", created_at: 4 }),
        ],
        edges: [{ kind: "depends_on", from: "first", to: "late" }],
      }),
      none(),
    );
    expect(layeredRows(model, "explore").map((row) => [row.node.id, row.depth])).toEqual([
      ["arch", 0],
      ["first", 1],
      ["late", 1],
    ]);
    expect(layeredRows(model, "execute").map((row) => [row.node.id, row.depth])).toEqual([["build", 0]]);
  });

  it("f_9_badges_index_reports_by_workflow_and_kind", () => {
    const index = indexReports([
      report("r1", { workflow_id: "w1", kind: "review", waiting: true }),
      report("r2", { workflow_id: "w1", kind: "presentation" }),
      report("r3", { workflow_id: "w2", kind: "presentation" }),
      report("r4", { workflow_id: null, kind: "review", waiting: true }),
    ]);
    expect(badgeOf(index.get("w1"))).toEqual({ review: true, presentation: true, waiting: true });
    expect(badgeOf(index.get("w2"))).toEqual({ review: false, presentation: true, waiting: false });
    expect(badgeOf(index.get("w3"))).toBe(NO_BADGE);
    expect([...index.keys()].sort()).toEqual(["w1", "w2"]);
  });

  it("f_9_expand_all_opens_nested_folds_until_nothing_is_left_folded", () => {
    const nested = goal({
      workflows: [
        workflow("w1", { state: "done", created_at: 1 }),
        workflow("w1a", { state: "done", parent_workflow_id: "w1", created_at: 2 }),
        workflow("w1b", { state: "done", parent_workflow_id: "w1", created_at: 3 }),
        workflow("w2", { state: "done", created_at: 4 }),
        workflow("w3", { state: "running", created_at: 5 }),
      ],
    });
    const expanded = allFolds(nested);
    expect([...expanded].sort()).toEqual(["goal/execute", "w1/execute"]);
    const model = buildGraph(nested, expanded);
    expect(summaries(model).every((summary) => summary.expanded)).toBe(true);
    expect(ids(model).filter((id) => !id.startsWith("fold:"))).toEqual(["w1", "w1a", "w1b", "w2", "w3"]);
  });

  it("f_9_cause_chain_lights_the_direct_non_containment_edges_of_a_node", () => {
    const model = buildGraph(finishedPair(), toggleFold(none(), ROOT_EXECUTE));
    const lit = causeChain(model, "w3");
    expect([...lit.edges].sort()).toEqual(["basis:w1a->w3", "depends_on:w1->w3", "depends_on:w2->w3"]);
    expect([...lit.nodes].sort()).toEqual(["w1", "w1a", "w2", "w3"]);
    expect([...causeChain(model, "w1a").edges]).toEqual(["basis:w1a->w3"]);
  });

  it("f_9_the_map_has_eight_looks_and_asks_on_waiting", () => {
    expect(LOOKS).toHaveLength(8);
    expect(LOOK_OF).toEqual({
      pending: "waiting",
      queued: "ready",
      running: "going",
      waiting: "going",
      blocked: "stopped",
      failed: "stopped",
      done: "completed",
      terminated: "dropped",
    });
    expect(asking(workflow("w", { state: "waiting" }))).toBe(true);
    expect(asking(workflow("w", { state: "running" }))).toBe(false);
  });

  it("f_9_the_map_places_both_lanes_and_hangs_submaps_under_their_leader", () => {
    const model = buildGraph(
      goal({
        kind: "Epic",
        workflows: [
          workflow("arch", { role_class: "architect", graph: "explore", state: "running", created_at: 1 }),
          workflow("owner", { parent_workflow_id: "arch", role_class: "module_owner", graph: "execute", state: "running", created_at: 2 }),
          workflow("leaf", { parent_workflow_id: "owner", graph: "execute", state: "pending", created_at: 3 }),
        ],
      }),
      none(),
    );
    const map = placeMap(model, 0);
    expect(map.cards.map((card) => [card.scope, card.depth])).toEqual([
      [null, 0],
      ["arch", 1],
      ["owner", 2],
    ]);
    const [root, child] = map.cards;
    expect(root?.bands.map((band) => [band.graph, band.count])).toEqual([
      ["explore", 1],
      ["execute", 0],
    ]);
    expect(child?.bands.map((band) => [band.graph, band.count])).toEqual([
      ["explore", 0],
      ["execute", 1],
    ]);
    expect(map.subs.map((sub) => sub.leader)).toEqual(["owner", "arch"]);
    expect(child?.x).toBe(CARD_PAD + INDENT);
    expect(map.width).toBeGreaterThanOrEqual(MIN_CARD_WIDTH);
    const arch = map.positions.get("arch");
    const leaf = map.positions.get("leaf");
    expect(arch !== undefined && leaf !== undefined && leaf.y > arch.y && leaf.x + TASK_WIDTH <= map.width).toBe(true);
  });
});
