- **daemon:** Peer collaboration's operator reads (#377, protocol 2.100): `peers.participants.list`,
  `peers.messages.list` and `peers.messages.get` under `runs.read` on the run's root, and the
  `peers.changed` notification. A hidden run, a guessed message id and one from another run tree
  all answer as missing; bodies appear only in `peers.messages.get`, and artifact references only
  to a caller that may read them. Off behind the `peer-collaboration` flag.
