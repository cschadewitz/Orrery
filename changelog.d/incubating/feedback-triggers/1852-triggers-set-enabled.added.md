- **protocol, daemon:** A feedback trigger can be paused and resumed over the daemon (#1852,
  protocol 2.81): `triggers.setEnabled` under `triggers.manage`, on the same rules as
  `orrery triggers disable` and `enable`, with an optional `cancel` that stops the binding's
  running work once the pause is durable. A run a trigger admitted carries `trigger` (binding,
  repository, pull request and batch ids) on its summary, taken from the dispatch intent that
  recorded it. Behind the `feedback-triggers` flag; `orrery serve` does not offer them yet.
