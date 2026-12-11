- **engine:** Hooks can gate `step.completing` and `memory.admitting` (#1941, tracking #1950),
  behind the incubating `hooks` flag. `HookCompletionGates` asks the configured command hooks that
  apply through the same gate runner plugins use, so a hook can only make a decision stricter, and
  fails closed: an untrusted hook, an `http` hook (no handler yet), a hook whose end the runner could
  not verify (`requireVerifiedCompletion`), one that failed or timed out, or hooks that cannot be
  found count as `fail` or `hold`, unless the hook sets `onFailure: continue`. At `step.completing`,
  after an agent turn's deliverables pass Orrery's own checks, `retry` sends the gate's reason as the
  next follow-up in a labelled, redacted `<orrery-hook>` block, using one of `completion.maxFollowUps`
  and never adding one (none left fails the step `HOOK_BLOCKED`, naming the gate), and `fail` fails
  the step `HOOK_BLOCKED`, not retried; that turn's preview is withheld, so hook text reaches only
  the agent. At `memory.admitting`, asked only about a note `memory.admission: auto` would admit, a
  `hold` keeps it waiting for a person: the hold is a `memory.held` record in the memory journal, by
  gate id and fixed codes only, which admission honours with or without a gate wired and which the
  journal enforces (only a person admits a held note), shown in `memory.digest`'s new optional
  `held`. A daemon from before the record refuses a journal holding one rather than admit the note. No answer can make a note
  active. `orrery serve` constructs no hook gates; plugins' gates are asked at `step.completing`
  with the flag on.
