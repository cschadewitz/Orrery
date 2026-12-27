- **cli, core, engine:** Feedback triggers' sealed verify setting (#1852):
  `feedbackTriggers.verifyIsolation.toolchain` in the workspace configuration, off unless written.
  Set, `orrery serve` asks the host once at its start for a bubblewrap namespace that binds verify
  inputs (Linux, the system's bubblewrap, a probe that passes), with the named toolchain directories
  read-only (named, not digested; no network, prepare included); where it is not offered, it logs
  why and verify stays provisional. `orrery triggers status` says whether this host offers it. It
  approves no publication by itself: the publisher holds a push to a network remote that has none
  (`publisher-secret-unavailable`) before anything is sent. Not a certified guard.
