- **cli:** `orrery triggers enroll` verifies the execution profile (#449) and records its digest:
  a Linux daemon, a `git-worktree` workspace with `isolateRoots: true`, and an agent on the
  experimental `codex-app-server` driver on Orrery's own host with no MCP servers, capabilities,
  secret references, exec gate or native hook, whose effective permission rules allow no command
  at all. Enrollment writes nothing to the config: the binding's `prepare` and `verify` vectors
  run on a grant scoped to one trigger run and their exact argv, re-checked against the binding
  and its revision just before each command runs, so ordinary agent runs are unchanged. Anything
  else is refused with every problem named. `enroll --update <bindingId>` re-verifies and accepts
  a changed profile. The digest detects a changed profile; it enforces nothing and certifies
  nothing, and the profile is not a certified execution guard. Behind the `feedback-triggers`
  flag.
