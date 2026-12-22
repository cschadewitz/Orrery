- **engine:** Feedback triggers: a batch whose run failed, was refused or was cancelled before anything was pushed now holds its lane `run-interrupted`, so the lane says why and Attention lists it, instead of going back to a plain `idle` (#2327).
  The next accepted review seals a new batch. Such a batch no longer counts as a round, but it still counts against the day's batches. Incubating.
