- **cli:** `orrery serve` offers `hooks.test` when the incubating `hooks` flag is on and it wires
  live dispatch (never `--read-only`) (#1944). A test runs over the same trust store, runner,
  containment, process slots and secrets as a delivery. Its writable-roots check is a snapshot of
  the roots the daemon tracks: the active generation's configuration roots, those of every
  generation a run the daemon drives or is admitting was admitted under, and the directories of
  every agent session it has open. `orrery hooks test --from-run <runId> --seq <n>` reads the event
  back from the run's own log, with the run's context and redaction as a delivery gets them, and
  also checks the roots of the generation that run was admitted under, finished or not; a cursor
  with no event, or a run whose generation cannot be read, is `HOOK_REFUSED` (`event-unavailable`). A test still records nothing: the hook journal and
  the effect outbox are left byte-identical.
