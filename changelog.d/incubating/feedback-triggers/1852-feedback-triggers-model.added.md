- **core:** Feedback-triggered workflows have a model (#1852): versioned, strict schemas for the
  intake event envelope, sealed batches, per-pull-request lanes, repository bindings with their
  limits, dispatch intents, effect intents and outcomes, and stable reason codes. Every decision
  binds to provider ids and git object ids; names are display only. Nothing uses it yet; it is off behind
  the `feedback-triggers` flag.
