- **protocol:** 2.20. `agents.detect` (under `agents.read`) reports whether a preset's
  default command or a configured agent's command resolves on the daemon's own machine, and an
  architecture mismatch, by looking only: it runs no agent, reads no credential and returns no
  path. The caller names preset or agent ids, never a path, and an unknown id refuses the call.
- **app:** Connect an agent looks for a preset's command where the daemon runs, so a remote daemon
  answers for its own machine; an edited command, or an older daemon, is looked for on this
  computer, and the line says which. The
  setup review's agent check is one line per agent, saying what was found and the next step,
  without the lines that were the same for every agent.
