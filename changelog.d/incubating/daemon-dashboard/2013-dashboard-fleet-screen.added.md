- **dashboard:** The Fleet screen and daemon switcher on a hub (#2013). A sign-in on a hub lands
  on the Fleet. It shows one card for the hub and one for each member, with its runs, waiting
  count and sessions (each a link to that daemon's rows), its link kind, and how current it is,
  in words: "Last heard" with the reason, "Not read yet", "Sign-in refused. Enroll again.",
  "This is not the daemon that was enrolled.", "This daemon does not serve a dashboard yet". A
  stale member's last numbers are dimmed, never shown as live. Totals cover only the hub and
  current members and say how many daemons that is ("Over 2 of 4 daemons"). A session that may
  not see members gets the hub's card and "No access" for the others. The runs, run, attention
  and agents screens show one member at a time under `/dashboard/daemons/<id>/` and say which.
  On a daemon that is not a hub none of this is drawn or read. The embedded module goes from
  347.4 KiB to 363.1 KiB of the unchanged 576 KiB budget.
