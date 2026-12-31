- **cli:** `orrery run`, `submit`, `answer`, `resume` and the other commands that drive a run
  themselves refuse one with an enabled gate hook, and name the hook (#2600, experimental `hooks`). They
  ran it without asking the hook. Start such a run through the daemon instead.
