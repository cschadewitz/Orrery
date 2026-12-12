- **daemon, app:** The coordinator's tools take a `daemon` (#1899, incubating flag `coordinator`; no
  protocol change): `here` by default, or a `coordinator.linkedDaemons` id, and `list_runs` and
  `list_approvals` also take `all`, which answers one group per daemon, each with when it was checked;
  an unreachable linked daemon says when it was last heard and shows no rows, never an empty list.
  The first call a thread makes on a linked daemon is a card that names the daemon and the store its
  discovery named; after it is approved, each routed call opens its own pinned connection, checks the
  link, route, enrollment, credential and workspace again before sending anything, and is refused if
  that daemon now serves another store. Reads come back labelled with their daemon, as data. Changes
  on a linked daemon go through this daemon's action gate with the daemon and its store bound into
  the approval, are never covered by a mandate, and are recorded `unknown` when the connection is lost
  after the call was sent; none is proposed while the coordinator credential is read-only there.
  Answers and workflow drafts are never routed. A link belongs to the person who enrolled it: the
  coordinator enrollment record now names them (`enrolledBy`, from the enrolling call's authenticated
  principal; `local-owner` for `orrery remote enroll --coordinator`), and only that person's threads
  may read, fan out to, be asked about or approve anything on it. A record from before this names
  nobody and is used by no one until it is enrolled again.
