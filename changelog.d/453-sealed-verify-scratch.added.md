- **cli, core, engine:** Feedback triggers' sealed verify works for repositories with dependencies
  whose tools write beside what they read (#453). `feedbackTriggers.verifyIsolation.scratch` names
  directories inside the work directory, such as `node_modules/.vite-temp`, that each verify
  command gets empty and writable; the rest stays read-only, and receipts and
  `orrery triggers status` list them. The feedback triggers page says how to install npm, pnpm and Go
  dependencies in the sealed step, which has no network. Not a certified guard.
