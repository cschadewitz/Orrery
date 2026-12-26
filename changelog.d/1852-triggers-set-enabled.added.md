- **protocol, daemon:** A feedback trigger can be paused and resumed over the daemon (#1852,
  protocol 2.81): `triggers.setEnabled` under `triggers.manage`, at the binding revision the caller
  read and on the same rules as `orrery triggers disable` and `enable`, refusing any change to a
  suspended binding, with an optional `cancel` that stops exactly the runs the binding's lanes held
  once the pause is durable, and only while it is still paused. A run a trigger admitted carries
  `trigger` (binding, repository, pull request and batch ids) on its summary, taken from the
  dispatch intent that recorded it. Behind the `feedback-triggers` flag; `orrery serve` does not
  offer the method yet.
