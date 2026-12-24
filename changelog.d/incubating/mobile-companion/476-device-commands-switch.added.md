- **app:** Settings › Devices shows whether each paired phone may send commands and whether it
  registered the Face ID confirmation key they need, with **Allow commands** and **Make
  read-only** (`devices.setPolicy`) (#476). Allowing commands is disabled, with the reason, for a
  phone that must pair again with the latest app first. A refusal is said in plain words.
- **cli:** `orrery devices policy <enrollmentId> commands|read-only [--json]` (#476). It goes
  through the running daemon, which decides whether it serves commands; with no daemon running,
  `read-only` is applied to the auth directory directly and `commands` is refused. Both keep the
  device's artifact-body grant.
