- **store:** Agent-designed views have a journal on every backend (#1963):
  `ui-views/<viewId>.jsonl` under the store, also on a store whose metadata is in SQLite, so no
  store format, schema or migration changes and a released Orrery opens the store as before.
  Every change is checked against the view it follows before it is written: only a person's own
  event keeps a draft, moves the current revision, pins or deletes, and a view holds its newest
  50 revisions. Deleting a view can purge its title, specs and comments from the log; a backup
  taken earlier still has them. Nothing writes the journal while the `agent-ui` flag is off.
