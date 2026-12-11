- **daemon, protocol:** a hub reads one member's rows and says when its fleet changed (#2012,
  protocol 2.158), behind the `daemon-dashboard` flag. `dashboard.runs`, `dashboard.run`,
  `dashboard.attention` and `dashboard.agents` take an optional `daemon`: the hub makes that one
  read of that member, by its fixed name over the enrolled link, and answers it as its own packet
  with the member's freshness beside it. A caller sees only what its grants on the hub allow, and
  a caller whose scope there is restricted sees no member. `dashboard.watch` on a hub also
  announces `fleet`, with the member's id, when what that watcher sees of a member changes, and
  members are read every 5 seconds only while such a watch is open. A browser session reaches
  these from #2013.
