- **protocol, daemon, cli:** The intake journal can be read over the daemon (#1852, protocol 2.80):
  `intake.list` pages one binding's observations as envelopes (ids, actor, observed head, digest,
  state and reason), and `intake.get` returns one, with its feedback text only when the caller also
  holds `artifacts.read`. `orrery triggers status [<bindingId>]` shows where each enrolled
  repository stands, from the running daemon. Both read only. Behind the `feedback-triggers` flag;
  `orrery serve` does not offer the two intake reads yet.
