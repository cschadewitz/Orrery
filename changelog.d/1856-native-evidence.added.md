- **testing:** native evidence for peer collaboration (#1856, #1854). A real `orrery serve` with the
  flag on runs five collaborating steps as real Claude Code processes on the Claude Agent SDK
  route. A scripted stand-in model drives them, and each agent makes its own peer tool calls. The
  run covers checkpoint delivery in an inbox turn, an operator's `peers.steer` into a running turn,
  a replayed send, a full mailbox, an expiry, an operator's cancel, and a daemon restart over the
  journal with an agent holding a claim. It is recorded at the new evidence level `native`, which
  `tools/peer-evidence-report.js` accepts with the route it ran on. The four cases it cannot drive
  are skipped with why, so the run is `incomplete`. It shows nothing about a real model's
  behaviour. The new **Peers native** workflow runs it on pull requests into `main` that touch peer
  code, and on demand.
