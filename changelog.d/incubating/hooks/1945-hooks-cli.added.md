- **cli:** `orrery hooks` manages and debugs hooks from a terminal (#1945, tracking #1950;
  incubating flag `hooks`): `list`, `show`, `pending` (also `trust --pending`), `trust`, `revoke`,
  `test`, `logs` and `validate`, each with `--json` printing the protocol's own result. Each uses
  the running daemon's hook method when it offers it, and otherwise (no daemon, or one with hooks
  off or too old) this workspace's store as its owner; `--local` chooses the store. A daemon
  named with `--host`, `--port` or `ORRERY_DAEMON_URL` is the only target: when it does not
  answer or lacks hooks, the command fails instead of acting on the local store. `trust` shows
  the review and, at a terminal, asks before trusting exactly those digests; without a terminal it
  trusts only with `--definition`/`--program`/`--interpreter`, and a changed hook is refused
  `REVISION_STALE`. `test` runs only through a daemon that offers `hooks.test` (`orrery serve`
  does not yet, and the CLI says why), warns that the real program runs and may have external
  effects, and asks first unless `--yes`. `logs` shows delivery ids, states, attempts, fixed codes
  and times as the daemon returns them; `--follow` polls until Ctrl-C. `validate` checks a
  configuration file offline and names each problem by its path. With a daemon that offers the
  methods, `hooks trust` and `hooks revoke` now go through it.
