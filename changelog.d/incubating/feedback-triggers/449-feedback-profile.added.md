- **cli:** `orrery triggers enroll` verifies the execution profile (#449) and records its digest:
  a Linux daemon, a `git-worktree` workspace with `isolateRoots: true`, and an agent on the
  experimental `codex-app-server` driver on Orrery's own host with no MCP servers, capabilities,
  secret references, exec gate or native hook, whose effective permission rules allow no command
  but the binding's `prepare` and `verify` vectors. Enrollment writes one exact allow rule per
  vector into the agent's config rules, keeping the YAML's comments, and only when the profile
  would be accepted. Anything else is refused with every problem named. `enroll --update
  <bindingId>` re-verifies and accepts a changed profile. The profile is not a certified
  execution guard. Behind the `feedback-triggers` flag.
