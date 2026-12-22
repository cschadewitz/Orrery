- **daemon:** `orrery serve` reports live peer presence (#2254, protocol 2.166): `listening` while
  a step's turn is inside `inbox_wait`, `busy` while a turn runs, `idle` between turns,
  `disconnected` when no live process holds the run's lease, `unknown` only when another process
  drives the run (or for a bridged or coordinator thread participant). It is derived from the
  run's lease and the session the step holds, never from history. Before, every open participant
  read `unknown`. A presence-only change (a turn or a blocking wait began or ended) now sends
  `peers.changed` with `reason: "presence"`, at most one per run tree each half second, so the
  app's Messages tab follows it with no message written; such a frame re-reads the participants
  only.
