- **engine:** Hooks have an observe dispatcher (#1937, tracking #1950), behind the incubating
  `hooks` flag and constructed by nothing yet but its tests. It reads every observe event from the
  lifecycle bus, matches it against the hooks that apply, and records each delivery in the hook
  journal before anything runs; it runs one hook's deliveries for one run in order and the rest in
  parallel, with five attempts and backoff, a `queuePerHook` bound whose overflow is recorded
  `skipped: backlog` with an attention item, and recovery after a crash that redelivers an
  interrupted delivery once with the same id and `redelivery: true`. Each attempt asks the trust
  store afresh, runs only the pinned copy, and re-checks the program against every directory agents
  can write at that moment. A command hook's answer is read only through
  `requireVerifiedCompletion`, which only the pid-namespace route's verified end passes (#2073);
  any other started command delivery is recorded `failed: completion-unverified`, never
  `succeeded`.
- **cli:** With the `hooks` flag on, `orrery serve` publishes `daemon.started`, `config.applied` and
  `daemon.stopping` on the lifecycle bus. `remote.changed` has no publisher yet.
