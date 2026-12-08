import { useWords } from "../../i18n/index.ts";
import { fill } from "../../ui/workflow-words.ts";
import styles from "./goal.module.css";
import { LOOK_OF, PARTITIONS, asking, badgeOf, layeredRows } from "./graph.ts";
import type { GraphModel, GraphNode, WorkflowReports } from "./graph.ts";
import { Badges, LookIcon } from "./MapParts.tsx";
import { GOAL_WORDS } from "./words.ts";

export interface MapListProps {
  readonly model: GraphModel;
  readonly selected: string | null;
  readonly reports: ReadonlyMap<string, WorkflowReports>;
  readonly onSelect: (workflowId: string) => void;
  readonly onToggle: (fold: string) => void;
}

const Row = ({ node, props }: { readonly node: GraphNode; readonly props: MapListProps }) => {
  const { t } = useWords(GOAL_WORDS);
  if (node.kind === "summary") {
    return (
      <button
        type="button"
        className={styles.listFold}
        data-dag-summary={node.fold}
        data-expanded={node.expanded ? "true" : "false"}
        aria-expanded={node.expanded}
        onClick={() => props.onToggle(node.fold)}
      >
        <span aria-hidden="true">{node.expanded ? "▾ " : "▸ "}</span>
        {fill(t("summary.title"), { n: String(node.branches) })} · ✓ {node.done} · — {node.terminated}
      </button>
    );
  }
  const { workflow } = node;
  const look = LOOK_OF[workflow.state];
  return (
    <button
      type="button"
      className={styles.listTask}
      data-dag-node={workflow.id}
      data-look={look}
      data-selected={props.selected === workflow.id ? "true" : "false"}
      aria-pressed={props.selected === workflow.id}
      aria-label={`${t(`look.${look}`)} · ${workflow.title}`}
      onClick={() => props.onSelect(workflow.id)}
    >
      <LookIcon look={look} />
      <span className={styles.listTitle}>{workflow.title}</span>
      {asking(workflow) ? (
        <span className={styles.listAsking} aria-hidden="true">
          ?
        </span>
      ) : null}
      <Badges badge={badgeOf(props.reports.get(workflow.id))} />
    </button>
  );
};

export const MapList = (props: MapListProps) => {
  const { t } = useWords(GOAL_WORDS);
  return (
    <div className={styles.layers} data-layers="">
      {PARTITIONS.map((partition) => {
        const rows = layeredRows(props.model, partition);
        return (
          <section key={partition} className={styles.layer} aria-label={t(`goal.lane_name.${partition}`)} data-layer={partition}>
            <h4 className={styles.layerTitle}>{fill(t(`goal.lane.${partition}`), { n: String(rows.length) })}</h4>
            {rows.length === 0 ? (
              <p className={styles.laneEmpty}>{t("goal.no_tasks")}</p>
            ) : (
              <ol className={styles.rows}>
                {rows.map(({ node, depth }) => (
                  <li key={node.id} data-depth={depth} style={{ paddingLeft: `${depth * 14}px` }}>
                    <Row node={node} props={props} />
                  </li>
                ))}
              </ol>
            )}
          </section>
        );
      })}
    </div>
  );
};
