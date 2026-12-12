- **cli:** Feedback triggers' acceptance (#1852, #2150) now publishes on the verify step's own
  `input-bound` evidence: the push-path cases give verify the host's bound inputs and no test
  marks the evidence. Those cases run only where Linux and the system's bubblewrap offer it, and a
  dedicated CI check requires that and fails on any skipped case; the hold path runs everywhere.
  The feature page now describes the bound verify path, what it does not cover, and that a push
  is held on any host or configuration where it cannot be enforced, `orrery serve` among them
  (it does not give verify that host yet). Incubating, not a certified guard.
