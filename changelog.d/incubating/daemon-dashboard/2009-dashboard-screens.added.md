- **dashboard:** The daemon dashboard's first screens (#2009): sign-in (one credential field,
  posted once to `/dashboard/api/session`, never kept by the page) and the overview of one daemon:
  its name, release, protocol, uptime and mode, a count per run status that links to the runs list
  filtered by it, the waiting count, agent sessions against the cap, agent health, the host's
  readings with the snapshot's own warnings, and what the session can see. A part the session
  cannot read says "no access", "unavailable" or "not measured", never zero. The overview is read
  again every 1.5 s with `since`; while the daemon is away the page keeps what it last heard and
  says when that was, and a daemon restart returns it to sign-in saying so. Sign-out leaves no data
  behind, back navigation included. Every packet goes through a reader that agrees with the
  contract's decoder on every fixture case and is compared with the signed-in daemon and
  principal before it is shown. `pnpm --filter @orrery/dashboard dev:fixtures` plays back the
  contract's fixtures, one case at a time with `?case=<id>`.
- **dashboard:** The runs, run, attention and agents screens (#2009). Runs lists what is active,
  then what finished, each filtered by the daemon and paged by its cursor, with each run's status,
  workflow, agent, host, what it waits on, last activity and how long it ran; a run lists its step
  attempts in order and what it waits on; attention lists what waits on a person, with the
  daemon's own count and where to answer (the Orrery app); agents lists kind, host, roles,
  handshake health and live sessions with their run and step. Status and structure only. The
  page follows the session's event stream and rereads what an invalidation names at once, and
  still rereads what it shows every 10 s (every 1.5 s while the stream is down), because an
  invalidation is a hint. The page now runs on Preact instead of React DOM, which takes the
  embedded module from 576.0 KiB to 346.5 KiB with the new screens included; the budget is
  unchanged.
