- **daemon:** With `feedback-triggers` on, `orrery serve` polls enrolled GitHub repositories into
  the intake journal (#451). One daemon per store polls, under a lease and the journal's fence;
  a worker whose lease tenure ended takes no fence and commits nothing.
  Every 60 seconds with jitter it reconciles the due bindings, round-robin within a budget. An
  enrolling binding gets its baseline and is then enabled. A rate limit waits for the provider's
  retry time and other failures back off. A renamed repository or a lost baseline suspends the
  binding. Each binding has a health record. Nothing dispatches yet.
