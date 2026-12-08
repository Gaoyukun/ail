# official 预设

`official` 随 `ail` 二进制内嵌，零提交、只读；它的每个文件都能用 `catalog_read(kind="docs", name="official/<路径>")` 读到，人类经 `GET /api/docs?name=official/<路径>` 读，不带 `name` 时列出全部（`query` 按名字与内容筛，`since` 翻页）。

## 内容

| 文件 | 是什么 |
| --- | --- |
| `official.yaml` | 意图到模板的路由、并行上限、闲置回收、额度用尽的识别规则 |
| `plugin.yaml` | 逻辑 `Role`（提示词与权限）与 `WorkflowTemplate` |
| `harnesses/` | claude、codex、antigravity、devin、dsh 五家 Harness 定义 |
| `bindings.yaml` | 每个角色的默认 Harness 绑定（见下文「默认绑定」） |
| `prompts/` | 各角色的提示词 |
| `docs/worker.md`、`docs/review.md`、`docs/called.md` | 工作流节点、评审节点、被调用会话的通则；角色提示词开头要求先读 |
| `docs/execute.md` | 实现节点的流程 |
| `docs/review-report.md`、`docs/presentation-report.md`、`docs/reporter-brief.md` 与两份 `-template.html` | 写评审报告、展示报告、交给 reporter 的说明 |
| `docs/study.md` | 学习任务的流程 |
| `docs/journal.md` | 查、补录、导出 `Journal` |
| `docs/glossary.md` | 系统级词汇表（引擎把它注入每个会话） |
| `scripts/` | 运维脚本（见下文） |

## 默认绑定

绑定只在 `cfg.db` 里，`official` 不参与解析。`bindings.yaml` 是现役配置迁来的一份推荐值，形状就是 `PUT /api/cfg/harness-bindings` 的请求体：转成 JSON 后原样提交到 `control` 面即可整份替换。它绑到 antigravity、claude、codex、devin 四家，模型名按各家当时的命名，按需改。

## 运维脚本

Python 3.10+、只用标准库，单份跨平台。人在终端里跑，Agent 用 `run` 跑；先用 `catalog_read` 读出脚本存成本机文件。都只经 `control` 面的接口或只读文件访问 Desk 的数据，不改 Desk 正在用的库。每个脚本带 `--help`。

| 脚本 | 做什么 | 例子 |
| --- | --- | --- |
| `orphan_worktrees.py` | 找出 `<projects-dir>/.worktrees/<名>/<项目>` 下没有活跃 Worktree 对应的目录，默认只列；`--delete` 才删目录并 `git worktree prune`，分支保留。在列表取下之后才建的目录跳过 | Desk 与 Client 同机：`python orphan_worktrees.py scan --projects-dir <dir> --client <名> --data-dir <Desk 数据目录>`；不同机：Desk 机上 `list-active --data-dir <dir> --out active.json`，拷过去后 `scan ... --active active.json` |
| `journal_export.py` | 经有界的 `GET /api/journal` 逐页导出 `Journal` 为一份 Markdown | `python journal_export.py --desk http://127.0.0.1:<端口> --out journal.md [--since 2026-12-01] [--until ...] [--project <名>] [--goal <id>]` |
| `cfg_snapshot.py` | `export` 用 SQLite 在线备份从只读连接复制 `cfg.db`，Desk 可以开着；`import` 要求 Desk 已停（拿不到 `desk.lock` 就拒绝），先校验快照完整、版本与表结构和现有 `cfg.db` 一致，把现有的存进 `backups/` 再替换 | `python cfg_snapshot.py export --data-dir <dir> --out cfg-snap.db`；停 Desk 后 `python cfg_snapshot.py import --data-dir <dir> --from cfg-snap.db` |
| `ail_check.py` | 体检一个仓库的 `.ail/`：Spec 入口 `spec/index.md` 在、文本文件是 UTF-8、每个任务目录名合规且 `task.md` 有三节（目标与验收、决策与依据、现状）、不超过 12,000 字、不指向别的任务目录、Markdown 相对链接都指得到。有问题退出码为 1 | `python ail_check.py --project <仓库根>` |
