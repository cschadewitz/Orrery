- **daemon:** The coordinator can author workflow drafts (#1891, experimental flag `coordinator`):
  `create_workflow_draft`, `open_workflow_draft`, `edit_workflow_draft` (1 to 200 semantic
  operations), `review_workflow_draft`, `dry_run_workflow_draft` and `discard_workflow_draft`. One
  approval per draft: approving the create or open makes the person's own draft, which opens in the
  workflow editor, and covers its later edits, reviews and dry runs in that thread, each made as the
  person, bound at the effect to that exact draft, a covering approval still in force, the running
  turn and their current authority. Discard always asks. A stale revision reaches the agent as
  `CONFIG_STALE`. Nothing is published.
