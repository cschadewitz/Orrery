- **store:** An effect outbox (`EffectOutbox`, #453) on the durable inbox base: one immutable
  intent per external write, synced before the write is made, then at most one settled outcome
  (`success`, `failed` or `held`); an `uncertain` record never settles an effect, and an intent
  with no outcome reads as pending, to be reconciled before any retry. Shaped for reuse by the
  tracker outbox (#350). Nothing uses it yet.
