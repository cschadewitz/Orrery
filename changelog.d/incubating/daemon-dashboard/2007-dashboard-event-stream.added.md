- **daemon, protocol, dashboard:** A signed-in dashboard page is told when to reread (#2007),
  behind the `daemon-dashboard` flag. `GET /dashboard/api/events` is a server-sent event stream
  for a browser session: the `dashboard.invalidated` events a bearer client gets from
  `dashboard.watch`, under the same per-event checks, behind the same gate as the dashboard's
  other API routes, and only for the collections a session can reread. Those follow the
  browser's method allowlist, so a stream names `overview` and `session` and never a run, a
  run's position, `runs`, `attention` or `agents`. It is a new browser-facing route and adds no
  method to the browser's allowlist, which stays `dashboard.session` and `dashboard.overview`;
  `subscribe` stays out of a session's reach. The stream ends when the session or its credential
  does, at the latest on the 5 second revalidation interval, sends a heartbeat comment every 15
  seconds, and replays nothing. A session may hold 4 streams; a fifth answers 429
  `WATCH_LIMITED`. The page's follower rereads whenever the stream opens, drops and reopens, or
  says something it cannot read.
