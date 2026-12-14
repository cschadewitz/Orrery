- **engine:** Hooks can gate `run.admit`, `step.pre` and `prompt.pre` (#1940, tracking #1950),
  behind the incubating `hooks` flag. `HookGates` asks the configured command hooks that apply at
  each gate through the same gate runner plugins use (`chainGateRunners` asks both), so a hook can
  only make a decision stricter. These gates fail closed: an untrusted hook, an `http` hook (no
  handler yet), a hook whose end the runner could not verify (`requireVerifiedCompletion`), one that
  failed or timed out, or hooks that cannot be found count as a block, unless the hook sets
  `onFailure: continue`. A `run.admit` block refuses the launch `HOOK_REFUSED` before anything of the
  run is written (no `run.created`), names the gate in the daemon log, and is a durable admission's
  final refusal. A `prompt.pre` block fails the step `HOOK_BLOCKED`, not retried; context a gate
  adds is appended to the prompt in a labelled `<orrery-hook id="...">` block, redacted and at most
  4 KiB per prompt, and `agent.turn.started` records each block's gate and size (`hookContext`),
  never its text. `orrery serve` does not construct `HookGates` yet; plugins' gates are asked at the
  new decision points with the flag on.
