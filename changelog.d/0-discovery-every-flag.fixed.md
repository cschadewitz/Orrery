- **daemon:** the app connects again after `hooks` or `peer-collaboration` is turned on. With
  either on, the daemon refused an owner's `operator.discover`, so after a restart the app stayed on
  "reconnecting" and could start no work. `feedback-triggers` and `mobile-companion` did the same.
