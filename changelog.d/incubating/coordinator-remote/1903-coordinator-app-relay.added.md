- **protocol, daemon:** The app relay's daemon side, protocol 2.90 (#1903, incubating flag
  `coordinator`): `coordinator.relay.offer`, `coordinator.relay.result` and the `coordinator.relay.call`
  notification, all on the socket only. An app offers its connection to the coordinator's daemon as
  the relay to its bundled daemon, which then becomes a linked daemon (`link: "relay"`) that only the
  offering person's coordinator threads may list, read or approve anything on, for as long as the
  connection lasts. It carries only the handshake and the coordinator's read methods; every session
  checks through it that the daemon behind it serves the offered store and reads the relay's
  credential as exactly the `coordinator` preset for this workspace's coordinator, and every call
  checks the relay and the offering credential again first. A closed or withdrawn relay is
  unreachable, and a call it was carrying is lost and said so. No listener is added.
