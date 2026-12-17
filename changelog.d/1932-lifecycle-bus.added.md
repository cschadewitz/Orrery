- **engine:** A typed lifecycle bus for hooks (#1932, tracking #1950), behind the incubating `hooks`
  flag: run logs, plan and memory journals and the daemon's own records mapped to version 1
  lifecycle events by pure folds, delivered after durability in log order with a cursor, replayable
  from that cursor, through bounded per-consumer queues that read a durable log back instead of
  dropping it. Gates check that an answer is at least as strict as the decision it was asked about,
  and record a weaker one as a gate failure. Plugins get `api.lifecycle.on` and
  `api.lifecycle.gate`, and a `step.pre` gate's `block` fails the step `HOOK_BLOCKED` before it
  starts. With the flag off nothing changes and plugins see no `api.lifecycle`.
