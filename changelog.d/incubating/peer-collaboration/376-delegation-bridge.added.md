- **daemon:** The delegation bridge for peer collaboration: participants of a delegated remote run
  and of the parent's group are mirrored on each other's daemon, and messages to a mirror are
  forwarded to the real participant on the other side, admitted there under that daemon's own
  rules. Forwarding is idempotent both ways (a reconnect or a restarted parent replays, never
  doubles), a refusal at the far end comes back to the sender as a status message, and artifact
  references are dropped with a note. Adds the `collaboration` admit field schema. Not yet wired
  to a delegation session or the protocol. Off behind `peer-collaboration`.
