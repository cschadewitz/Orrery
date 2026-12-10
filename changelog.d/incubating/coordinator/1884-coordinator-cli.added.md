- **cli:** `orrery coordinator threads`, `orrery coordinator chat` and `orrery coordinator stop` talk
  to the daemon's coordinator from a terminal, over the same methods the app uses, for a server
  reached over SSH and for tests. They work against a remote daemon with `ORRERY_DAEMON_URL` and a
  credential from `ORRERY_DAEMON_TOKEN_FILE`. What the coordinator says is printed inert, as the
  CLI prints an agent's question. A daemon or credential without the coordinator gets a message
  that says what it needs. Behind the incubating `coordinator` flag.
