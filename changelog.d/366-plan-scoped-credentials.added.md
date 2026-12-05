- **daemon:** A credential can be scoped to specific plans. `orrery auth issue --plan-scope <id or key>`
  (repeatable) lets a bounded client, such as a bot that only sees its own runs, read and decide
  on those plans without being granted the whole workspace. Any other plan answers as one that
  does not exist, `plan.changed` reaches it only for its plans, and item, claim and journal views
  leave out the ids of runs outside its run scope. See `docs/daemon-security.md`.
