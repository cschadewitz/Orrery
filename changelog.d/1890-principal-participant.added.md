- **daemon, protocol:** A coordinator thread can take part in a run's peer collaboration as its
  owner (#1890, protocol 2.104, with `peer-collaboration` on too): `peers.join`, `peers.send`,
  `peers.inbox` and `peers.ack` under the new `peers.participate` grant, reached through four
  coordinator-only tools. Joining and sending are actions the person approves; reading the inbox is
  a read, and peer text is data. `peers.participants.list` lists such participants under
  `principals`.
