- **daemon:** With the `agent-ui` flag on, the daemon keeps a person's agent-designed views
  (#1967, protocol 2.141): `ui.views.list`, `get`, `save`, `activate`, `pin`, `unpin`, `rename`
  and `delete`, and the notification `ui.changed`. A view belongs to the principal whose
  credential saved it, and anyone else's view answers as one that does not exist. A save never
  changes which revision its owner sees, and records whether it came from the person or through
  a tool. Writes need the new permission `ui.write`. An owner keeps up to 100 views and 20
  drafts, and a draft nobody kept is removed after 14 days.
