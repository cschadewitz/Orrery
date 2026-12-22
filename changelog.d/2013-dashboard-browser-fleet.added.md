- **daemon:** A signed-in dashboard page on a hub may read the fleet and one member's rows
  (#2013), behind the `daemon-dashboard` flag. The browser's method allowlist also holds
  `dashboard.fleet`, still written out in code, and `daemon` on `dashboard.runs`,
  `dashboard.run`, `dashboard.attention` and `dashboard.agents` is accepted from a session. Each
  is a read made as the session's principal under its grants on the hub; a session whose scope
  there is restricted sees every member as `forbidden`, and no member is asked anything for it.
  The session's event stream follows the allowlist, so on a hub it also names `fleet` with the
  member's id, only when what that session sees of a member moved.
