- **protocol:** 2.20. `agents.detect` (under `agents.read`) reports which agent commands
  resolve on the daemon's own machine, with the path found and an architecture mismatch, by
  looking only: it runs no agent and reads no credential.
- **app:** Connect an agent looks for the command where the daemon runs, so a remote daemon
  answers for its own machine; against an older daemon it still looks on this computer. The
  setup review's agent check is one line per agent, saying what was found and the next step,
  without the lines that were the same for every agent.
