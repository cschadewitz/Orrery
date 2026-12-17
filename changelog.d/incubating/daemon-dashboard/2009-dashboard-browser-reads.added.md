- **daemon:** A signed-in dashboard page may read runs, one run, attention and agents (#2009),
  behind the `daemon-dashboard` flag. The browser's method allowlist grows from
  `dashboard.session` and `dashboard.overview` to also hold `dashboard.runs`, `dashboard.run`,
  `dashboard.attention` and `dashboard.agents`, still written out in code. Each is a read made
  as the session's principal, under its own grants and the dashboard read limit; every other
  method stays `AUTH_FORBIDDEN` to a session. The session's event stream follows the allowlist,
  so it now also names `runs`, `attention` and `agents`, with a run's id and position only for
  a run the session can see.
