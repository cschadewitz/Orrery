- **app:** Linked daemons in the app (#1901, incubating flag `coordinator`; no protocol minor). A
  coordinator thread's header lists the daemons this person's coordinator can reach, from
  `coordinator.daemons.list` while the focused daemon lists it: each with its link kind (over SSH, or
  through this app, reachable only while it is open), reachable or unreachable with when it was last
  heard and checked, and Check again. A link the daemon refuses (enrolled by another person, an owner
  not on record, a changed route, workspace or credential) shows the daemon's own sentence and
  nothing of the store behind it, with Enroll again in Settings where that is the way back. On
  Machines, a watched machine whose coordinator has actions waiting says how many, read from
  `coordinator.threads.list` only where its `hello.methods` lists it, following up to five pages of
  open threads; Focus to decide focuses it through the normal connection path. When threads are
  left unread past those pages and none found so far waits, it says the check was incomplete, with
  Focus to check, rather than nothing. Nothing is written to a watched machine.
