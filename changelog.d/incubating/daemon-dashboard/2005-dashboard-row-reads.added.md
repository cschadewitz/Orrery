- **protocol, daemon:** The daemon dashboard lists what its overview counts (#2005, protocol
  2.151), behind the `daemon-dashboard` flag. `dashboard.runs` pages runs with a status filter,
  `dashboard.run` answers one run with its step attempts and open asks, `dashboard.attention`
  pages open gates and permission asks and then failed runs, and `dashboard.agents` lists agents
  with their health, session use and the steps in progress on them. Every row is one the caller's
  own `runs.list`, `runs.get`, `inputs.list` or `agents.list` returns, and a run outside the
  caller's scope answers the same not-found as one that does not exist. Rows are status and
  structure: no launch variable, prompt, agent output, artifact, gate question or option, path,
  configuration or error text, and a failure is its code. A reply holds 100 rows and 256 KiB at
  most and says `truncated` past either; a cursor from another daemon boot, caller or filter
  answers `restartRequired`. Each credential may make 120 dashboard reads a minute; past that
  the answer is the retryable `RATE_LIMITED` refusal, and other callers are not affected.
