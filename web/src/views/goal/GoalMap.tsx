import { Handle, MarkerType, Position, ReactFlow } from "@xyflow/react";
import type { CoordinateExtent, Edge, Node, NodeProps, NodeTypes, ReactFlowInstance } from "@xyflow/react";
import "@xyflow/react/dist/style.css";
import { useCallback, useMemo, useRef, useState } from "react";
import { useWords } from "../../i18n/index.ts";
import { useRuntime } from "../../runtime/react.tsx";
import type { GoalDetail } from "../../runtime/reads.tsx";
import { mountRef } from "../../ui/primitives.ts";
import { fill } from "../../ui/workflow-words.ts";
import styles from "./goal.module.css";
import { LOOK_OF, ROOT_FOLD, asking, badgeOf, causeChain, scopeOf } from "./graph.ts";
import type { EdgeKind, GraphEdge, GraphModel, Lit, ReportBadge, SummaryNode, WorkflowNode, WorkflowReports } from "./graph.ts";
import { CAPTION_HEIGHT, TASK_HEIGHT, TASK_WIDTH, placeMap } from "./layout.ts";
import type { LaneBand } from "./layout.ts";
import { Badges, LookIcon, MapLegend } from "./MapParts.tsx";
import { GOAL_WORDS } from "./words.ts";

type Hover = (id: string | null) => void;

type Tone = "lit" | "dim" | null;

type CardData = { readonly title: string; readonly code: string; readonly count: number };

type LanesData = { readonly bands: readonly LaneBand[] };

type SubData = { readonly leader: string };

type TaskData = {
  readonly node: WorkflowNode;
  readonly badge: ReportBadge;
  readonly selected: boolean;
  readonly tone: Tone;
  readonly onSelect: (workflowId: string) => void;
  readonly onHover: Hover;
};

type FoldData = { readonly node: SummaryNode; readonly tone: Tone; readonly onToggle: (fold: string) => void };

type CardNode = Node<CardData, "card">;

type LanesNode = Node<LanesData, "lanes">;

type SubNode = Node<SubData, "sub">;

type TaskNode = Node<TaskData, "task">;

type FoldNode = Node<FoldData, "fold">;

type MapNode = CardNode | LanesNode | SubNode | TaskNode | FoldNode;

const CardView = ({ data }: NodeProps<CardNode>) => {
  const { t } = useWords(GOAL_WORDS);
  return (
    <div className={styles.mapCard} data-map-card={data.code}>
      <div className={styles.mapHead}>
        <span className={styles.mapTitle}>{data.title}</span>
        <code>{data.code}</code>
        <span className={styles.mapCount}>{fill(t("goal.tasks"), { n: String(data.count) })}</span>
      </div>
      <MapLegend />
    </div>
  );
};

const LanesView = ({ data }: NodeProps<LanesNode>) => {
  const { t } = useWords(GOAL_WORDS);
  return (
    <div className={styles.lanes}>
      {data.bands.map((band) => (
        <div key={band.graph} className={styles.band} data-lane={band.graph} style={{ top: band.top, width: band.width, height: band.height }}>
          <span className={styles.laneName}>{fill(t(`goal.lane.${band.graph}`), { n: String(band.count) })}</span>
          {band.count === 0 ? <span className={styles.laneNone}>{t("goal.no_tasks")}</span> : null}
        </div>
      ))}
    </div>
  );
};

const SubView = ({ data }: NodeProps<SubNode>) => {
  const { t } = useWords(GOAL_WORDS);
  return (
    <div className={styles.sub} data-submap={data.leader}>
      <Handle type="target" id="in-left" position={Position.Left} isConnectable={false} className={styles.handle} style={{ top: CAPTION_HEIGHT / 2 }} />
      <span className={styles.subCaption}>{fill(t("goal.sub"), { id: data.leader })}</span>
    </div>
  );
};

const NodeHandles = () => (
  <>
    <Handle type="target" id="in-left" position={Position.Left} isConnectable={false} className={styles.handle} />
    <Handle type="target" id="in-top" position={Position.Top} isConnectable={false} className={styles.handle} />
    <Handle type="target" id="in-bottom" position={Position.Bottom} isConnectable={false} className={styles.handle} />
    <Handle type="source" id="out-right" position={Position.Right} isConnectable={false} className={styles.handle} />
    <Handle type="source" id="out-top" position={Position.Top} isConnectable={false} className={styles.handle} />
    <Handle type="source" id="out-bottom" position={Position.Bottom} isConnectable={false} className={styles.handle} />
  </>
);

const TaskView = ({ data }: NodeProps<TaskNode>) => {
  const { t } = useWords(GOAL_WORDS);
  const { workflow } = data.node;
  const look = LOOK_OF[workflow.state];
  const hover = (id: string | null) => () => data.onHover(id);
  return (
    <>
      <NodeHandles />
      <button
        type="button"
        className={styles.task}
        data-dag-node={workflow.id}
        data-look={look}
        data-state={workflow.state}
        data-asking={asking(workflow) ? "true" : "false"}
        data-replaced={workflow.replaced ? "true" : "false"}
        data-selected={data.selected ? "true" : "false"}
        data-tone={data.tone ?? ""}
        aria-pressed={data.selected}
        aria-label={`${t(`look.${look}`)} · ${workflow.title}`}
        title={workflow.title}
        onClick={() => data.onSelect(workflow.id)}
        onMouseEnter={hover(workflow.id)}
        onMouseLeave={hover(null)}
        onFocus={hover(workflow.id)}
        onBlur={hover(null)}
      >
        <LookIcon look={look} />
        <span className={styles.taskId}>{workflow.id}</span>
        <span className={styles.taskTitle}>{workflow.title}</span>
        {asking(workflow) ? (
          <span className={styles.asking} aria-hidden="true">
            ?
          </span>
        ) : null}
        <Badges badge={data.badge} />
      </button>
    </>
  );
};

const FoldView = ({ data }: NodeProps<FoldNode>) => {
  const { t } = useWords(GOAL_WORDS);
  const { node } = data;
  return (
    <>
      <NodeHandles />
      <button
        type="button"
        className={styles.fold}
        data-dag-summary={node.fold}
        data-expanded={node.expanded ? "true" : "false"}
        data-tone={data.tone ?? ""}
        aria-expanded={node.expanded}
        onClick={() => data.onToggle(node.fold)}
      >
        <span className={styles.foldTitle}>
          <span aria-hidden="true">{node.expanded ? "▾ " : "▸ "}</span>
          {fill(t("summary.title"), { n: String(node.branches) })}
        </span>
        <span className={styles.foldCounts}>
          <span data-summary-count="done">✓ {node.done}</span>
          <span data-summary-count="terminated">— {node.terminated}</span>
          <span>{t(node.expanded ? "summary.collapse" : "summary.expand")}</span>
        </span>
      </button>
    </>
  );
};

const NODE_TYPES: NodeTypes = Object.freeze({ card: CardView, lanes: LanesView, sub: SubView, task: TaskView, fold: FoldView });

const EDGE_CLASS: Readonly<Record<EdgeKind, string | undefined>> = Object.freeze({
  contains: styles.edgeContains,
  depends_on: styles.edgeDependsOn,
  basis: styles.edgeBasis,
  replaces: styles.edgeReplaces,
});

const HIDE_ATTRIBUTION = Object.freeze({ hideAttribution: true });

const FIT = Object.freeze({ padding: 0.06, maxZoom: 1, minZoom: 0.15 });

const FIXED_VIEWPORT = Object.freeze({ x: 0, y: 0, zoom: 1 });

const toneOf = (lit: Lit | null, id: string): Tone => (lit === null ? null : lit.nodes.has(id) ? "lit" : "dim");

const STATIC = Object.freeze({ selectable: false, draggable: false, focusable: false });

export interface GoalMapProps {
  readonly goal: GoalDetail;
  readonly model: GraphModel;
  readonly selected: string | null;
  readonly reports: ReadonlyMap<string, WorkflowReports>;
  readonly fit: boolean;
  readonly onSelect: (workflowId: string) => void;
  readonly onToggle: (fold: string) => void;
}

const GoalMap = ({ goal, model, selected, reports, fit, onSelect, onToggle }: GoalMapProps) => {
  const { frame } = useRuntime();
  const flow = useRef<ReactFlowInstance<MapNode, Edge> | null>(null);
  const [width, setWidth] = useState(0);
  const [hovered, setHovered] = useState<string | null>(null);

  const refit = useCallback(
    () =>
      frame(() => {
        void flow.current?.fitView(FIT);
      }),
    [frame],
  );

  const measure = useCallback(
    mountRef<HTMLDivElement>((element) => {
      let cancel: (() => void) | null = null;
      setWidth(element.clientWidth);
      const observer = new ResizeObserver(() => {
        setWidth(element.clientWidth);
        if (fit) {
          cancel?.();
          cancel = refit();
        }
      });
      observer.observe(element);
      return () => {
        observer.disconnect();
        cancel?.();
      };
    }),
    [fit, refit],
  );

  const placed = useMemo(() => placeMap(model, fit ? 0 : width), [model, fit, width]);
  const lit = hovered === null ? null : causeChain(model, hovered);

  const workflowIds = new Set(goal.workflows.map((workflow) => workflow.id));
  const scopeCount = (scope: string | null): number =>
    goal.workflows.filter(
      (workflow) => (workflow.parent_workflow_id !== null && workflowIds.has(workflow.parent_workflow_id) ? workflow.parent_workflow_id : null) === scope,
    ).length;

  const toggle = (fold: string): void => {
    onToggle(fold);
    if (fit) {
      refit();
    }
  };

  const at = (id: string): { readonly x: number; readonly y: number } => {
    const point = placed.positions.get(id);
    if (point === undefined) {
      throw new Error(`the goal map layout did not place node ${id}`);
    }
    return point;
  };

  const nodes: MapNode[] = [
    ...placed.cards.map((card): CardNode => {
      const leader = card.scope === null ? null : goal.workflows.find((workflow) => workflow.id === card.scope);
      return {
        id: `card:${card.scope ?? ROOT_FOLD}`,
        type: "card",
        position: { x: card.x, y: card.y },
        width: card.width,
        height: card.height,
        data: { title: leader?.title ?? goal.title, code: leader?.id ?? goal.id, count: scopeCount(card.scope) },
        zIndex: -3,
        ...STATIC,
      };
    }),
    ...placed.cards.map(
      (card): LanesNode => ({
        id: `lanes:${card.scope ?? ROOT_FOLD}`,
        type: "lanes",
        position: { x: card.lanes.x, y: card.lanes.y },
        width: card.lanes.width,
        height: card.lanes.height,
        data: { bands: card.bands },
        zIndex: -2,
        ...STATIC,
      }),
    ),
    ...placed.subs.map(
      (sub): SubNode => ({
        id: `sub:${sub.leader}`,
        type: "sub",
        position: { x: sub.x, y: sub.y },
        width: sub.width,
        height: sub.height,
        data: { leader: sub.leader },
        zIndex: -2,
        ...STATIC,
      }),
    ),
    ...model.nodes.map((node): TaskNode | FoldNode =>
      node.kind === "workflow"
        ? {
            id: node.id,
            type: "task",
            position: at(node.id),
            width: TASK_WIDTH,
            height: TASK_HEIGHT,
            data: {
              node,
              badge: badgeOf(reports.get(node.id)),
              selected: selected === node.id,
              tone: toneOf(lit, node.id),
              onSelect,
              onHover: setHovered,
            },
            zIndex: 1,
            ...STATIC,
          }
        : {
            id: node.id,
            type: "fold",
            position: at(node.id),
            width: TASK_WIDTH,
            height: TASK_HEIGHT,
            data: { node, tone: toneOf(lit, node.id), onToggle: toggle },
            zIndex: 1,
            ...STATIC,
          },
    ),
  ];

  const graphNode = new Map(model.nodes.map((node) => [node.id, node]));
  const ends = (edge: GraphEdge): { readonly sourceHandle: string; readonly targetHandle: string } => {
    const from = graphNode.get(edge.from);
    const to = graphNode.get(edge.to);
    if (from === undefined || to === undefined) {
      throw new Error(`the goal map has an edge ${edge.id} to a node it does not draw`);
    }
    if (from.graph === to.graph && scopeOf(from) === scopeOf(to)) {
      return { sourceHandle: "out-right", targetHandle: "in-left" };
    }
    return at(from.id).y < at(to.id).y ? { sourceHandle: "out-bottom", targetHandle: "in-top" } : { sourceHandle: "out-top", targetHandle: "in-bottom" };
  };

  const edges: Edge[] = [
    ...model.edges.flatMap((edge): Edge[] => {
      if (edge.kind === "contains") {
        return [];
      }
      const on = lit?.edges.has(edge.id) ?? false;
      const tone = lit === null ? "" : on ? styles.lit : styles.dim;
      return [
        {
          id: edge.id,
          source: edge.from,
          target: edge.to,
          ...ends(edge),
          type: "straight",
          className: `${EDGE_CLASS[edge.kind] ?? ""} ${tone ?? ""}`,
          ...STATIC,
          ...(edge.kind === "depends_on"
            ? { markerEnd: { type: MarkerType.ArrowClosed, width: 14, height: 14, color: on ? "var(--desk-accent)" : "var(--desk-faint)" } }
            : {}),
        },
      ];
    }),
    ...placed.subs.map(
      (sub): Edge => ({
        id: `contains:${sub.leader}->sub:${sub.leader}`,
        source: sub.leader,
        target: `sub:${sub.leader}`,
        sourceHandle: "out-bottom",
        targetHandle: "in-left",
        type: "smoothstep",
        className: `${EDGE_CLASS.contains ?? ""} ${lit === null ? "" : (styles.dim ?? "")}`,
        ...STATIC,
      }),
    ),
  ];

  const extent: CoordinateExtent = [
    [0, 0],
    [placed.width, placed.height],
  ];

  return (
    <div ref={measure} className={fit ? styles.fill : styles.canvas} style={fit ? undefined : { height: placed.height }} data-dag="">
      {fit || width > 0 ? (
        <ReactFlow<MapNode, Edge>
          nodes={nodes}
          edges={edges}
          nodeTypes={NODE_TYPES}
          onInit={(instance) => {
            flow.current = instance;
          }}
          {...(fit ? { fitView: true, fitViewOptions: FIT, minZoom: 0.15, maxZoom: 1.5 } : { defaultViewport: FIXED_VIEWPORT, minZoom: 1, maxZoom: 1, translateExtent: extent })}
          zoomOnScroll={fit}
          zoomOnPinch={fit}
          panOnScroll={false}
          preventScrolling={fit}
          nodesDraggable={false}
          nodesConnectable={false}
          nodesFocusable={false}
          edgesFocusable={false}
          elementsSelectable={false}
          zoomOnDoubleClick={false}
          proOptions={HIDE_ATTRIBUTION}
        />
      ) : null}
    </div>
  );
};

export default GoalMap;
