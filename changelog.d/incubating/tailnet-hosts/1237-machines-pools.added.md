- **protocol, daemon, app:** The Machines surface shows the focused daemon's remote pools
  (#1237). Each pool has a line with its members, how many are draining and the sessions held on
  them; each remote has a line with the pools it is in, where it is draining, and its sessions
  against the cap this daemon has learned from it, or that the cap is not known until it
  answers. Read from `agents.list` while the surface is open, again on **Check again**, and
  dropped if the connection moved before the answer came. Protocol 2.19 adds the optional
  `pools` and `sessionSlots.inUse.remotes` to `agents.list`, sent only with the flag on.
