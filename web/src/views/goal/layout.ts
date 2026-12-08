import { Graph, layout } from "@dagrejs/dagre";
import type { GraphLabel, NodeLabel } from "@dagrejs/dagre";
import type { Graph as GraphName } from "../../runtime/reads.tsx";
import { PARTITIONS, leadersOf, scopeOf } from "./graph.ts";
import type { GraphModel, GraphNode } from "./graph.ts";

export const TASK_WIDTH = 176;
export const TASK_HEIGHT = 40;
export const LANE_PAD = 12;
export const LANE_HEAD = 22;
export const GAP_X = 44;
export const GAP_Y = 10;
export const MIN_LANE_WIDTH = 420;
export const CARD_PAD = 10;
export const CARD_GAP = 6;
export const HEAD_HEIGHT = 20;
export const LEGEND_HEIGHT = 40;
export const CAPTION_HEIGHT = 18;
export const SUB_GAP = 4;
export const SUB_MARGIN = 12;
export const INDENT = 24;
export const MIN_CARD_WIDTH = 640;

export interface Point {
  readonly x: number;
  readonly y: number;
}

export interface Box extends Point {
  readonly width: number;
  readonly height: number;
}

export interface LaneBand {
  readonly graph: GraphName;
  readonly top: number;
  readonly width: number;
  readonly height: number;
  readonly count: number;
}

export interface MapCard extends Box {
  readonly scope: string | null;
  readonly depth: number;
  readonly lanes: Box;
  readonly bands: readonly LaneBand[];
}

export interface SubBox extends Box {
  readonly leader: string;
}

export interface MapLayout {
  readonly cards: readonly MapCard[];
  readonly subs: readonly SubBox[];
  readonly positions: ReadonlyMap<string, Point>;
  readonly width: number;
  readonly height: number;
}

interface LanePlan {
  readonly graph: GraphName;
  readonly members: readonly GraphNode[];
  readonly width: number;
  readonly height: number;
  readonly at: ReadonlyMap<string, Point>;
}

interface ScopePlan {
  readonly scope: string | null;
  readonly lanes: readonly LanePlan[];
  readonly children: readonly ScopePlan[];
  readonly needed: number;
}

const byOrder = (a: GraphNode, b: GraphNode): number => a.order - b.order || a.id.localeCompare(b.id);

export const laneCount = (members: readonly GraphNode[]): number =>
  members.reduce((sum, node) => sum + (node.kind === "workflow" ? 1 : node.expanded ? 0 : node.branches), 0);

const planLane = (model: GraphModel, graph: GraphName, members: readonly GraphNode[]): LanePlan => {
  if (members.length === 0) {
    return { graph, members, width: MIN_LANE_WIDTH, height: LANE_HEAD + 2 * LANE_PAD + TASK_HEIGHT, at: new Map() };
  }
  const ids = new Set(members.map((node) => node.id));
  const dag = new Graph<GraphLabel, NodeLabel, object>();
  dag.setGraph({ rankdir: "LR", nodesep: GAP_Y, ranksep: GAP_X, marginx: 0, marginy: 0 });
  dag.setDefaultEdgeLabel(() => ({}));
  for (const node of members) {
    dag.setNode(node.id, { width: TASK_WIDTH, height: TASK_HEIGHT });
  }
  for (const edge of model.edges) {
    if (edge.kind !== "contains" && ids.has(edge.from) && ids.has(edge.to)) {
      dag.setEdge(edge.from, edge.to);
    }
  }
  layout(dag);
  const centre = (id: string): Point => {
    const { x, y } = dag.node(id);
    if (x === undefined || y === undefined) {
      throw new Error(`dagre did not place node ${id}`);
    }
    return { x, y };
  };
  const columns = new Map<number, GraphNode[]>();
  for (const node of members) {
    const { x } = centre(node.id);
    columns.set(x, [...(columns.get(x) ?? []), node]);
  }
  const at = new Map<string, Point>();
  for (const [x, column] of columns) {
    column.sort((a, b) => centre(a.id).y - centre(b.id).y);
    column.forEach((node, row) => {
      at.set(node.id, { x: LANE_PAD + x - TASK_WIDTH / 2, y: LANE_HEAD + LANE_PAD + row * (TASK_HEIGHT + GAP_Y) });
    });
  }
  const rows = Math.max(...[...columns.values()].map((column) => column.length));
  const size = dag.graph();
  return {
    graph,
    members,
    width: Math.max(MIN_LANE_WIDTH, 2 * LANE_PAD + (size.width ?? TASK_WIDTH)),
    height: LANE_HEAD + 2 * LANE_PAD + rows * (TASK_HEIGHT + GAP_Y) - GAP_Y,
    at,
  };
};

const planScope = (model: GraphModel, scope: string | null, leaders: ReadonlySet<string>): ScopePlan => {
  const members = model.nodes.filter((node) => scopeOf(node) === scope).sort(byOrder);
  const lanes = PARTITIONS.map((graph) => planLane(model, graph, members.filter((node) => node.graph === graph)));
  const children = lanes
    .flatMap((lane) => [...lane.members].sort((a, b) => (lane.at.get(a.id)?.y ?? 0) - (lane.at.get(b.id)?.y ?? 0) || byOrder(a, b)))
    .filter((node) => leaders.has(node.id))
    .map((node) => planScope(model, node.id, leaders));
  const lanesWidth = Math.max(...lanes.map((lane) => lane.width)) + 2;
  const needed = Math.max(MIN_CARD_WIDTH, 2 * CARD_PAD + Math.max(lanesWidth, ...children.map((child) => INDENT + child.needed)));
  return { scope, lanes, children, needed };
};

export const placeMap = (model: GraphModel, minWidth: number): MapLayout => {
  const leaders = leadersOf(model);
  const root = planScope(model, null, leaders);
  const cards: MapCard[] = [];
  const subs: SubBox[] = [];
  const positions = new Map<string, Point>();
  const place = (plan: ScopePlan, x: number, y: number, width: number, depth: number): number => {
    const lanesTop = y + CARD_PAD + HEAD_HEIGHT + CARD_GAP + LEGEND_HEIGHT + CARD_GAP;
    const lanesX = x + CARD_PAD;
    const bands: LaneBand[] = [];
    const bandWidth = Math.max(...plan.lanes.map((lane) => lane.width));
    let bandTop = 1;
    for (const lane of plan.lanes) {
      bands.push({ graph: lane.graph, top: bandTop, width: bandWidth, height: lane.height, count: laneCount(lane.members) });
      for (const [id, point] of lane.at) {
        positions.set(id, { x: lanesX + 1 + point.x, y: lanesTop + bandTop + point.y });
      }
      bandTop += lane.height;
    }
    const lanes: Box = { x: lanesX, y: lanesTop, width: width - 2 * CARD_PAD, height: bandTop + 1 };
    let cursor = lanes.y + lanes.height;
    for (const child of plan.children) {
      if (child.scope === null) {
        throw new Error("a submap must hang under a leader workflow");
      }
      const subTop = cursor + CARD_GAP;
      const subX = x + CARD_PAD + SUB_MARGIN;
      const childHeight = place(child, x + CARD_PAD + INDENT, subTop + CAPTION_HEIGHT + SUB_GAP, width - 2 * CARD_PAD - INDENT, depth + 1);
      const sub: SubBox = { leader: child.scope, x: subX, y: subTop, width: width - 2 * CARD_PAD - SUB_MARGIN, height: CAPTION_HEIGHT + SUB_GAP + childHeight };
      subs.push(sub);
      cursor = sub.y + sub.height;
    }
    const height = cursor + CARD_PAD - y;
    cards.push({ scope: plan.scope, depth, x, y, width, height, lanes, bands });
    return height;
  };
  const width = Math.max(minWidth, root.needed);
  const height = place(root, 0, 0, width, 0);
  return { cards: cards.sort((a, b) => a.depth - b.depth || a.y - b.y), subs, positions, width, height };
};
