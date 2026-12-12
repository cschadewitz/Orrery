- **engine, daemon, cli:** `orrery serve` runs peer collaboration's mailboxes (#375): the peer
  service is built over the store's mailbox journal (refused on a store that cannot keep it
  durably), recovered at start (claims a stopped process held come back as possible duplicates,
  expired messages are written, participants of finished runs are closed, nothing is reopened),
  swept on time, fenced by the run's lease, and checked against the run owner's current
  `peers.use` at every operation: a revoked grant closes the participant as `revoked`. Refusals
  and mailbox facts go to the audit log with ids only. Off behind the `peer-collaboration` flag.
