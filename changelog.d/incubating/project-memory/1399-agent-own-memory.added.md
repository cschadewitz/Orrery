- **agents:** With project memory on (#1387), ORCA switches off the memory Claude Code and Codex
  keep for themselves between sessions, so what is remembered comes from ORCA alone; an agent's
  `ownMemory: on` keeps it on beside ORCA's (#1399). Workspace instruction files are still read.
  Each session's opened event records what was done. Off behind the `project-memory` flag.
