- **engine, daemon:** Feedback recovery sweep (#452, #454), behind the `feedback-triggers` flag.
  A bounded sweep, meant to run at daemon start and on a timer, looks up each dispatched or
  uncertain batch's admission under its stored key as the trigger principal and moves the lane
  on, or leaves it occupied and `uncertain` while the answer is not known; it never admits a
  second run. For a binding that is not enabled it fences the key instead, so a racing
  admission either is answered or can never start a run. A run that ended hands the lane to
  publication; a started run that nothing drives ends its batch (`run-interrupted`) so the next
  batch seals from the current head. Nothing starts the sweep yet; incubating, not a certified
  guard.
