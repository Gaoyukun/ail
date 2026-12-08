import { useWords } from "../../i18n/index.ts";
import { useRead } from "../../runtime/reads.tsx";
import type { CatalogData, Project } from "../../runtime/reads.tsx";
import { ErrorAlert } from "../../ui/ErrorAlert.tsx";
import styles from "./config.module.css";
import { Block } from "./parts.tsx";
import { CONFIG_WORDS } from "./words.ts";

const NO_INPUT = Object.freeze({ params: {}, query: {}, body: null });

const GoalTemplates = ({ goals }: { readonly goals: CatalogData["goals"] }) => {
  const { t } = useWords(CONFIG_WORDS);
  return (
    <>
      <h4 className={styles.groupTitle}>{t("catalog.goals")}</h4>
      {goals.length === 0 ? <p className={styles.empty}>{t("config.none")}</p> : null}
      {goals.map((goal) => (
        <details key={goal.ref} className={styles.entry} data-catalog-goal={goal.ref}>
          <summary>
            <code>{goal.ref}</code> · {goal.nodes.length} {t("catalog.nodes")}
          </summary>
          <ul className={styles.plain}>
            {goal.nodes.map((node) => (
              <li key={node.id}>
                <code>{node.id}</code> → <code>{node.workflow}</code>
                {node.depends_on.length === 0 ? null : ` (${t("catalog.depends_on")} ${node.depends_on.join(", ")})`}
              </li>
            ))}
          </ul>
          <span className={styles.minor}>input_schema</span>
          <pre className={styles.pre}>{JSON.stringify(goal.input_schema, null, 2)}</pre>
        </details>
      ))}
    </>
  );
};

const WorkflowTemplates = ({ workflows }: { readonly workflows: CatalogData["workflows"] }) => {
  const { t } = useWords(CONFIG_WORDS);
  return (
    <>
      <h4 className={styles.groupTitle}>{t("catalog.workflows")}</h4>
      {workflows.length === 0 ? <p className={styles.empty}>{t("config.none")}</p> : null}
      {workflows.map((workflow) => (
        <details key={workflow.ref} className={styles.entry} data-catalog-workflow={workflow.ref}>
          <summary>
            <code>{workflow.ref}</code> · {workflow.role_class} · {workflow.graph}
          </summary>
          <dl className={styles.facts}>
            <dt>role_class</dt>
            <dd>{workflow.role_class}</dd>
            <dt>graph</dt>
            <dd>{workflow.graph}</dd>
            <dt>closing_mode</dt>
            <dd>{workflow.closing_mode}</dd>
            <dt>budget_exempt</dt>
            <dd>{String(workflow.budget_exempt)}</dd>
          </dl>
          <ol className={styles.chain}>
            {workflow.chain.map((step) => (
              <li key={step.node}>
                <code>{step.node}</code>: <code>{step.role}</code>
                {step.rollback_to === null ? null : ` · ${t("catalog.rollback_to")} ${step.rollback_to}`}
                {step.max_rounds === null ? null : ` · ${t("catalog.max_rounds")} ${step.max_rounds}`}
              </li>
            ))}
          </ol>
        </details>
      ))}
    </>
  );
};

const Harnesses = ({ harnesses }: { readonly harnesses: CatalogData["harnesses"] }) => {
  const { t } = useWords(CONFIG_WORDS);
  return (
    <>
      <h4 className={styles.groupTitle}>{t("catalog.harnesses")}</h4>
      <table className={styles.table}>
        <thead>
          <tr>
            <th>{t("catalog.name")}</th>
            <th>default_mode</th>
            <th>capacity</th>
          </tr>
        </thead>
        <tbody>
          {harnesses.map((harness) => (
            <tr key={harness.name} data-catalog-harness={harness.name}>
              <td>
                <code>{harness.name}</code>
              </td>
              <td>{harness.default_mode ?? t("config.none")}</td>
              <td>{harness.capacity ?? t("config.none")}</td>
            </tr>
          ))}
        </tbody>
      </table>
    </>
  );
};

const Roles = ({ roles }: { readonly roles: CatalogData["roles"] }) => {
  const { t } = useWords(CONFIG_WORDS);
  return (
    <>
      <h4 className={styles.groupTitle}>{t("catalog.roles")}</h4>
      {roles.map((role) => (
        <details key={role.ref} className={styles.entry} data-catalog-role={role.ref}>
          <summary>
            <code>{role.ref}</code> · {role.executor} · {role.tier ?? t("config.none")}
          </summary>
          <dl className={styles.facts}>
            <dt>executor</dt>
            <dd>{role.executor}</dd>
            <dt>tier</dt>
            <dd>{role.tier ?? t("config.none")}</dd>
            <dt>{t("catalog.binding")}</dt>
            <dd>
              {role.binding === null
                ? (role.unbound ?? t("config.none"))
                : [role.binding.harness, role.binding.model, role.binding.thinking, role.binding.client_name]
                    .filter((part) => part !== null)
                    .join(" · ")}
            </dd>
            <dt>{t("catalog.permissions")}</dt>
            <dd>{role.permissions.length === 0 ? t("config.none") : role.permissions.join(" ")}</dd>
          </dl>
        </details>
      ))}
    </>
  );
};

const Catalog = () => {
  const { t } = useWords(CONFIG_WORDS);
  const catalog = useRead("Catalog", NO_INPUT);
  if (catalog.status === "loading") {
    return <p className={styles.empty}>{t("config.loading")}</p>;
  }
  if (catalog.status === "error") {
    return <ErrorAlert error={catalog.error} />;
  }
  const data = catalog.data;
  return (
    <div className={styles.group} data-catalog="">
      <dl className={styles.facts}>
        <dt>{t("catalog.main_project")}</dt>
        <dd>
          <code>{data.main_project}</code>
        </dd>
        <dt>{t("catalog.main_client")}</dt>
        <dd>{data.main_client}</dd>
      </dl>
      <GoalTemplates goals={data.goals} />
      <WorkflowTemplates workflows={data.workflows} />
      <Harnesses harnesses={data.harnesses} />
      <Roles roles={data.roles} />
    </div>
  );
};

const checkoutText = (checkout: Project["checkout"]): string => {
  if (checkout === null) {
    return "—";
  }
  return checkout.state === "failed" ? `failed · ${checkout.client} · ${checkout.code}: ${checkout.message}` : `${checkout.state} · ${checkout.client}`;
};

const Projects = () => {
  const { t } = useWords(CONFIG_WORDS);
  const projects = useRead("ProjectList", NO_INPUT);
  return (
    <div className={styles.group}>
      <h4 className={styles.groupTitle}>{t("catalog.projects")}</h4>
      {projects.status === "loading" ? <p className={styles.empty}>{t("config.loading")}</p> : null}
      {projects.status === "error" ? <ErrorAlert error={projects.error} /> : null}
      {projects.status === "ready" && projects.data.items.length === 0 ? <p className={styles.empty}>{t("config.none")}</p> : null}
      {projects.status === "ready"
        ? projects.data.items.map((project) => (
            <details key={project.name} className={styles.entry} data-project={project.name}>
              <summary>
                <code>{project.name}</code> · {project.kind} · {project.client}
                {project.archived ? ` · ${t("catalog.archived")}` : ""}
              </summary>
              <dl className={styles.facts}>
                <dt>{t("main.remote")}</dt>
                <dd>{project.remote === null ? t("config.none") : <code className={styles.message}>{project.remote}</code>}</dd>
                <dt>{t("catalog.branch")}</dt>
                <dd>
                  <code>{project.branch}</code>
                </dd>
                <dt>main_locked</dt>
                <dd>{String(project.main_locked)}</dd>
                <dt>{t("catalog.checkout")}</dt>
                <dd data-checkout={project.checkout?.state ?? ""}>{checkoutText(project.checkout)}</dd>
                <dt>meta</dt>
                <dd>{project.meta ?? t("config.none")}</dd>
              </dl>
            </details>
          ))
        : null}
    </div>
  );
};

export const CatalogSection = () => (
  <Block id="catalog">
    <Catalog />
    <Projects />
  </Block>
);
