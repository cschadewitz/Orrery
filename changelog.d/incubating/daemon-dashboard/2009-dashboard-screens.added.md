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
  principal before it is shown. The runs, attention and agents lists have routes and links but
  arrive with the 2.151 reads. `pnpm --filter @orrery/dashboard dev:fixtures` plays back the
  contract's fixtures, one case at a time with `?case=<id>`.
