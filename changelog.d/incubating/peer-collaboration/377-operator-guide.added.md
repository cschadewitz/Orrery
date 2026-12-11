- **docs:** the peer collaboration operator and recovery guide (#377): where the mailbox lives
  across SSH hosts and delegated daemons, every limit with its default and ceiling, a symptom
  table for each delivery state, crash and restart behaviour, and how to produce the five-agent
  evidence report (`node tools/peer-evidence-report.js`). The report labels the evidence as
  fixture evidence (level `synthetic`), validates each run and judges its status from its
  results, and reports a run that skipped a required case as incomplete (exit status 3).
  `MULTI-MACHINE.md` gains a peer collaboration section.
