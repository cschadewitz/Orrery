- **protocol, daemon:** A dashboard client is told when to reread (#2007, protocol 2.152), behind
  the `daemon-dashboard` flag. `dashboard.watch` on the socket starts a stream of
  `dashboard.invalidated` notifications, each naming a collection (`overview`, `runs`,
  `attention`, `agents`, `session`) and, for runs and attention, the run and its event position.
  It carries no title, status, text or count. Each one is derived from a run, step, ask or agent
  notification that passed the existing notification check for that caller, before the watch
  holds anything of it and again immediately before it is sent, so a run outside the caller's
  scope causes none, takes no room in the caller's watch and cannot end it. Changes to one run
  are coalesced to one invalidation a second, and nothing is sent because time passed. A revoked credential
  closes the connection; a credential whose grants changed gets one `session` invalidation and
  the watch ends. A credential may hold 16 watches and a daemon 128; past either the answer is
  the retryable `WATCH_LIMITED` refusal. Nothing is replayed: a client that reconnects rereads.
