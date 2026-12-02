- **protocol:** 2.35. Each field of `config.get`'s `formSchema` may carry a `presentation` (label,
  tier, group and help), so every client draws the same settings, and `config.get` takes
  `flatSchema: false` to leave out the older flat `schema` description, which is now optional in
  the result. An older client still gets it, and the app falls back to its own copy of the labels
  against an older daemon.
