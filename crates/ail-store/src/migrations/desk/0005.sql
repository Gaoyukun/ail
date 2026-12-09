ALTER TABLE workflows ADD COLUMN target_paths TEXT NOT NULL DEFAULT '[]' CHECK (json_valid(target_paths) AND json_type(target_paths) = 'array');
DROP TRIGGER workflows_frozen;
CREATE TRIGGER workflows_frozen BEFORE UPDATE OF goal_id, project, replaces_workflow_id, role_class, module_name, graph, intent, template, closing_mode, budget_exempt, budget_scope_id, task_id, target_paths ON workflows
WHEN NEW.goal_id IS NOT OLD.goal_id
  OR NEW.project IS NOT OLD.project
  OR NEW.replaces_workflow_id IS NOT OLD.replaces_workflow_id
  OR NEW.role_class IS NOT OLD.role_class
  OR NEW.module_name IS NOT OLD.module_name
  OR NEW.graph IS NOT OLD.graph
  OR NEW.intent IS NOT OLD.intent
  OR NEW.template IS NOT OLD.template
  OR NEW.closing_mode IS NOT OLD.closing_mode
  OR NEW.budget_exempt IS NOT OLD.budget_exempt
  OR NEW.budget_scope_id IS NOT OLD.budget_scope_id
  OR (OLD.task_id IS NOT NULL AND NEW.task_id IS NOT OLD.task_id)
  OR NEW.target_paths IS NOT OLD.target_paths
BEGIN SELECT RAISE(ABORT, 'FROZEN_COLUMN'); END;
