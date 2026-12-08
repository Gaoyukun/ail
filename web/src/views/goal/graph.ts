import type { GoalDetail, Graph as GraphName, ReportSummary, Workflow, WorkflowState } from "../../runtime/reads.tsx";
import { isFinished } from "../../ui/workflow.ts";

export const PARTITIONS = Object.freeze(["explore", "execute"] as const satisfies readonly GraphName[]);

export const EDGE_KINDS = Object.freeze(["contains", "depends_on", "basis", "replaces"] as const);

export type EdgeKind = (typeof EDGE_KINDS)[number];

export const ROOT_FOLD = "goal";

export const LOOKS = Object.freeze(["draft", "held", "waiting", "ready", "going", "stopped", "completed", "dropped"] as const);

export type Look = (typeof LOOKS)[number];

export const LOOK_OF: Readonly<Record<WorkflowState, Look>> = Object.freeze({
  pending: "waiting",
  queued: "ready",
  running: "going",
  waiting: "going",
  blocked: "stopped",
  failed: "stopped",
  done: "completed",
  terminated: "dropped",
});

export const asking = (workflow: Pick<Workflow, "state">): boolean => workflow.state === "waiting";

export interface WorkflowNode {
  readonly kind: "workflow";
  readonly id: string;
  readonly graph: GraphName;
  readonly parent: string | null;
  readonly order: number;
  readonly workflow: Workflow;
}

export interface SummaryNode {
  readonly kind: "summary";
  readonly id: string;
  readonly fold: string;
  readonly graph: GraphName;
  readonly parent: string | null;
  readonly order: number;
  readonly branches: number;
  readonly done: number;
  readonly terminated: number;
  readonly members: readonly string[];
  readonly expanded: boolean;
}

export type GraphNode = WorkflowNode | SummaryNode;

export interface GraphEdge {
  readonly id: string;
  readonly kind: EdgeKind;
  readonly from: string;
  readonly to: string;
}

export interface GraphModel {
  readonly nodes: readonly GraphNode[];
  readonly edges: readonly GraphEdge[];
}

export const summaryId = (fold: string): string => `fold:${fold}`;

export const edgeId = (kind: EdgeKind, from: string, to: string): string => `${kind}:${from}->${to}`;

const byCreation = (a: Workflow, b: Workflow): number => a.created_at - b.created_at || a.id.localeCompare(b.id);

export const foldKey = (parent: string | null, graph: GraphName): string => `${parent ?? ROOT_FOLD}/${graph}`;

export const buildGraph = (detail: Pick<GoalDetail, "workflows" | "edges">, expanded: ReadonlySet<string>): GraphModel => {
  const byId = new Map(detail.workflows.map((workflow) => [workflow.id, workflow]));
  const parentOf = (workflow: Workflow): string | null =>
    workflow.parent_workflow_id !== null && byId.has(workflow.parent_workflow_id) ? workflow.parent_workflow_id : null;
  const children = new Map<string | null, Workflow[]>();
  for (const workflow of [...detail.workflows].sort(byCreation)) {
    const parent = parentOf(workflow);
    children.set(parent, [...(children.get(parent) ?? []), workflow]);
  }
  const kidsOf = (id: string | null): readonly Workflow[] => children.get(id) ?? [];
  const finishedBranch = (workflow: Workflow): boolean =>
    isFinished(workflow.state) && kidsOf(workflow.id).every(finishedBranch);
  const subtree = (workflow: Workflow): Workflow[] => [workflow, ...kidsOf(workflow.id).flatMap(subtree)];

  const folded = new Map<string, string>();
  const summaries: SummaryNode[] = [];
  const visit = (parent: string | null): void => {
    const kids = kidsOf(parent);
    const hidden = new Set<Workflow>();
    for (const graph of PARTITIONS) {
      const finished = kids.filter((kid) => kid.graph === graph && finishedBranch(kid));
      if (finished.length < 2) {
        continue;
      }
      const fold = foldKey(parent, graph);
      const id = summaryId(fold);
      const members = finished.flatMap(subtree);
      const open = expanded.has(fold);
      summaries.push({
        kind: "summary",
        id,
        fold,
        graph,
        parent,
        order: Math.min(...members.map((member) => member.created_at)),
        branches: finished.length,
        done: members.filter((member) => member.state === "done").length,
        terminated: members.filter((member) => member.state === "terminated").length,
        members: members.map((member) => member.id),
        expanded: open,
      });
      if (!open) {
        for (const member of members) {
          folded.set(member.id, id);
        }
        for (const kid of finished) {
          hidden.add(kid);
        }
      }
    }
    for (const kid of kids) {
      if (!hidden.has(kid)) {
        visit(kid.id);
      }
    }
  };
  visit(null);

  const nodes: GraphNode[] = [
    ...[...detail.workflows]
      .sort(byCreation)
      .filter((workflow) => !folded.has(workflow.id))
      .map(
        (workflow): WorkflowNode => ({
          kind: "workflow",
          id: workflow.id,
          graph: workflow.graph,
          parent: parentOf(workflow),
          order: workflow.created_at,
          workflow,
        }),
      ),
    ...summaries,
  ];

  const at = (id: string): string => folded.get(id) ?? id;
  const edges = new Map<string, GraphEdge>();
  const link = (kind: EdgeKind, from: string, to: string): void => {
    if (!byId.has(from) || !byId.has(to)) {
      return;
    }
    const source = at(from);
    const target = at(to);
    if (source === target) {
      return;
    }
    const id = edgeId(kind, source, target);
    edges.set(id, { id, kind, from: source, to: target });
  };
  for (const workflow of detail.workflows) {
    const parent = parentOf(workflow);
    if (parent !== null) {
      link("contains", parent, workflow.id);
    }
    if (workflow.replaces_workflow_id !== null) {
      link("replaces", workflow.replaces_workflow_id, workflow.id);
    }
  }
  for (const edge of detail.edges) {
    link(edge.kind, edge.from, edge.to);
  }
  return { nodes, edges: [...edges.values()] };
};

export const toggleFold = (expanded: ReadonlySet<string>, fold: string): ReadonlySet<string> => {
  const next = new Set(expanded);
  if (!next.delete(fold)) {
    next.add(fold);
  }
  return next;
};

export const allFolds = (detail: Pick<GoalDetail, "workflows" | "edges">): ReadonlySet<string> => {
  let expanded = new Set<string>();
  for (;;) {
    const folds = buildGraph(detail, expanded).nodes.flatMap((node) => (node.kind === "summary" ? [node.fold] : []));
    const next = new Set([...expanded, ...folds]);
    if (next.size === expanded.size) {
      return expanded;
    }
    expanded = next;
  }
};

export interface Lit {
  readonly nodes: ReadonlySet<string>;
  readonly edges: ReadonlySet<string>;
}

export const causeChain = (model: GraphModel, id: string): Lit => {
  const nodes = new Set([id]);
  const edges = new Set<string>();
  for (const edge of model.edges) {
    if (edge.kind !== "contains" && (edge.from === id || edge.to === id)) {
      edges.add(edge.id);
      nodes.add(edge.from);
      nodes.add(edge.to);
    }
  }
  return { nodes, edges };
};

export const scopeOf = (node: GraphNode): string | null => node.parent;

export const leadersOf = (model: GraphModel): ReadonlySet<string> => {
  const shown = new Set(model.nodes.map((node) => node.id));
  return new Set(model.nodes.flatMap((node) => (node.parent !== null && shown.has(node.parent) ? [node.parent] : [])));
};

export interface ListRow {
  readonly node: GraphNode;
  readonly depth: number;
}

const siblingOrder = (siblings: readonly GraphNode[], edges: readonly GraphEdge[]): GraphNode[] => {
  const ids = new Set(siblings.map((node) => node.id));
  const waiting = new Map(siblings.map((node) => [node.id, 0]));
  const after = new Map<string, string[]>();
  for (const edge of edges) {
    if (edge.kind === "depends_on" && ids.has(edge.from) && ids.has(edge.to)) {
      waiting.set(edge.to, (waiting.get(edge.to) ?? 0) + 1);
      after.set(edge.from, [...(after.get(edge.from) ?? []), edge.to]);
    }
  }
  const pending = [...siblings].sort((a, b) => a.order - b.order || a.id.localeCompare(b.id));
  const ordered: GraphNode[] = [];
  while (pending.length > 0) {
    const index = pending.findIndex((node) => (waiting.get(node.id) ?? 0) === 0);
    const [next] = pending.splice(index === -1 ? 0 : index, 1);
    if (next === undefined) {
      break;
    }
    ordered.push(next);
    for (const target of after.get(next.id) ?? []) {
      waiting.set(target, (waiting.get(target) ?? 0) - 1);
    }
  }
  return ordered;
};

export const layeredRows = (model: GraphModel, partition: GraphName): readonly ListRow[] => {
  const inPartition = model.nodes.filter((node) => node.graph === partition);
  const ids = new Set(inPartition.map((node) => node.id));
  const hostOf = (node: GraphNode): string | null => (node.parent !== null && ids.has(node.parent) ? node.parent : null);
  const rows: ListRow[] = [];
  const place = (host: string | null, depth: number): void => {
    const siblings = inPartition.filter((node) => hostOf(node) === host);
    for (const node of siblingOrder(siblings, model.edges)) {
      rows.push({ node, depth });
      place(node.id, depth + 1);
    }
  };
  place(null, 0);
  return rows;
};

export interface ReportBadge {
  readonly review: boolean;
  readonly presentation: boolean;
  readonly waiting: boolean;
}

export interface WorkflowReports {
  readonly review: readonly ReportSummary[];
  readonly presentation: readonly ReportSummary[];
}

export const indexReports = (reports: readonly ReportSummary[]): ReadonlyMap<string, WorkflowReports> => {
  const index = new Map<string, WorkflowReports>();
  for (const report of reports) {
    if (report.workflow_id === null) {
      continue;
    }
    const known = index.get(report.workflow_id) ?? { review: [], presentation: [] };
    index.set(
      report.workflow_id,
      report.kind === "review"
        ? { ...known, review: [...known.review, report] }
        : { ...known, presentation: [...known.presentation, report] },
    );
  }
  return index;
};

export const NO_BADGE: ReportBadge = Object.freeze({ review: false, presentation: false, waiting: false });

export const badgeOf = (reports: WorkflowReports | undefined): ReportBadge =>
  reports === undefined
    ? NO_BADGE
    : {
        review: reports.review.length > 0,
        presentation: reports.presentation.length > 0,
        waiting: [...reports.review, ...reports.presentation].some((report) => report.waiting),
      };
