DROP TRIGGER sessions_frozen;
CREATE TRIGGER sessions_frozen BEFORE UPDATE OF owner, workflow_id, node_id, parent_session_id, goal_id, role, permissions, harness, model, thinking, client, machine_set, interactive, project ON sessions
WHEN NEW.owner IS NOT OLD.owner
  OR NEW.workflow_id IS NOT OLD.workflow_id
  OR NEW.node_id IS NOT OLD.node_id
  OR NEW.parent_session_id IS NOT OLD.parent_session_id
  OR NEW.goal_id IS NOT OLD.goal_id
  OR NEW.role IS NOT OLD.role
  OR NEW.permissions IS NOT OLD.permissions
  OR (OLD.owner <> 'server' AND (NEW.harness IS NOT OLD.harness OR NEW.model IS NOT OLD.model OR NEW.thinking IS NOT OLD.thinking OR NEW.client IS NOT OLD.client))
  OR NEW.machine_set IS NOT OLD.machine_set
  OR NEW.interactive IS NOT OLD.interactive
  OR NEW.project IS NOT OLD.project
BEGIN SELECT RAISE(ABORT, 'FROZEN_COLUMN'); END;
