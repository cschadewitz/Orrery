- **cli:** `orrery serve` runs hooks when the incubating `hooks` flag is on (#1950). It recovers the
  hook journal at start and subscribes the observe dispatcher to the lifecycle bus. `http` deliveries
  go through the effect outbox under the store. The `run.admit`, `step.pre`, `prompt.pre`,
  `step.completing` and `memory.admitting` hook gates are chained after plugins' gates, and the
  `tool.pre` and `permission.request` gates are attached to every agent session. A run's hooks are
  those of the generation it was admitted under and of its pinned workflow (`HookRunScopes`). A
  run whose hooks cannot be read fails closed at every gate. The writable-roots check covers the
  configuration roots and the directories of every agent session the daemon has open. Command hooks
  run only in this host's containment, and a hook's answer is read only from a `verified` end. A
  hook's secrets are decided on the daemon owner's grants and audited as `secret.use`. The daemon
  lets running deliveries finish, up to 5 seconds, when it stops. `mcp` and `orrery` hooks are
  still unavailable: deliveries are skipped, and gates fail closed. `hooks.test` is still not
  offered by `orrery serve`. With the flag off, `orrery serve` constructs none of this and creates
  no hook file.
