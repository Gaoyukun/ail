# Journal

Journal 记下发生过的事：工作流的结果由引擎记，用户可以在 Desk 上补录。

- 会话里读：`catalog_read(kind="journal", query="<关键词>", since=<毫秒>, until=<毫秒>, limit=<条数>)`，从最近的往前翻；返回带 `next_until` 时，用它作下一页的 `until`。`name` 填 `Goal` id 或项目名只看它的，`query` 按种类或摘要里的字筛。
- 补录：在 Desk 的控制面 `POST /api/journal`，正文 `{"summary": "<一句话>", "detail": {...}, "goal_id": "<可选>", "project": "<可选>"}`。只读面和会话里都不能写。
- 按时间段读：`GET /api/journal?since=<毫秒>&until=<毫秒>&project=<项目>&goal_id=<Goal>&limit=<条数>`，每条有 `seq`、`at`、`kind`、`summary`、`detail` 和关联的 `goal_id`、`project`、`workflow_id`、`session_id`、`client`；从头往后翻用 `after_seq`（取上一页最后一条的 `seq`），从最近往前翻用 `tail=true` 再 `before_seq`，`limit` 默认 50、上限 200，`has_more` 说明还有没有。
- 导出成 Markdown：运维脚本 `journal_export.py`，用法见 `official/docs/readme.md`。
