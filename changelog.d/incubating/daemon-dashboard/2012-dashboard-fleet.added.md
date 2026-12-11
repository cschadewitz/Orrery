- **daemon, protocol, core:** a daemon can read other daemons for its dashboard (#2012, protocol
  2.154), behind the `daemon-dashboard` flag. `dashboard.members` in the configuration names up to
  16 of its `remotes`; such a daemon is a hub and answers `dashboard.fleet`: each member's last
  overview, how fresh it is (`current`, `stale`, `never`, `refused`, `identity-changed`,
  `unsupported`) and a fixed word saying why. Each member is read with the read-only credential
  `orrery remote enroll <id> --dashboard` issued, only over the enrolled link and only after the
  member proved it is the enrolled workspace; nothing is written and nothing but
  `dashboard.overview` is asked. A member that stops answering keeps its last overview, marked
  with when it was last heard; a refused credential or a different daemon behind the link drops
  it at once. Held in memory only, so a restart starts every member at "not read yet". Members
  are shown only to a caller whose scope on the hub is unrestricted, each part under its own
  grant. Not yet open to a browser session.
