- **daemon:** With the `agent-ui` flag on, the daemon keeps a person's agent-designed views
  (#1967, protocol 2.141): `ui.views.list`, `get`, `save`, `activate`, `pin`, `unpin`, `rename`
  and `delete`, and the notification `ui.changed`. A view belongs to the principal whose
  credential saved it, and anyone else's view answers as one that does not exist. A save never
  changes which revision its owner sees. Proposing and keeping are separate permissions:
  `ui.propose` saves a draft or a revision, and `ui.manage` activates, pins, renames and
  deletes, so a credential issued to an agent with `ui.read` and `ui.propose` can propose and
  can keep nothing. The daemon records who saved a revision from the credential the call came
  through, never from the request. An owner keeps up to 100 views and 20 drafts, and a draft
  nobody kept is removed after 14 days.
