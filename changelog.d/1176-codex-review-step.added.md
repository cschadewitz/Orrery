- **workflows:** an agent step with `review` runs the agent's own code review of the uncommitted
  changes, a base branch or a commit, read-only, and records the findings as a `review` artifact.
  Only the experimental Codex app-server driver runs one (#1176).
