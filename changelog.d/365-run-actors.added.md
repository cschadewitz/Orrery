- **daemon:** a run says who started and who cancelled it: `runs.get` and `runs.list` carry
  `startedBy` and `cancelledBy` (protocol 2.14), read from the run's log. The public log now
  names only the principal of every actor, never the credential it used, and a run whose log
  and ownership record disagree about who started it is visible to no restricted principal
  (#365).
