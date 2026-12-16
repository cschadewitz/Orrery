- **cli:** A finished `orrery` command now exits on its own instead of through `process.exit`. On
  Node 24, `process.exit` could hang forever when a background compile was waiting for a garbage
  collection, so a command run over ssh (a remote `orrery auth issue`, `list` or `revoke` during
  enrollment) sometimes never returned and the caller gave up after 60 s. A command that still
  holds a handle open after two seconds is ended as before.
