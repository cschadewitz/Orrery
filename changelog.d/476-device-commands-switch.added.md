- **daemon:** `devices.setMode { enrollmentId, mode }` (#476, protocol 2.171; `devices.manage`, owner
  only, never a device credential) sets a paired phone's mode to `commands` or `read-only` alone. It
  keeps the artifact-body grant the daemon holds, read in the same registry transaction, so a list
  gone stale in one client can neither restore a grant withdrawn in another nor widen one. Its other
  checks are `devices.setPolicy`'s. `devices.setPolicy` keeps its contract: it replaces the whole
  policy, so one that does not name `artifactBodies` withdraws the grant.
- **app:** Settings › Devices shows whether each paired phone may send commands and whether it
  registered the confirmation key (Face ID or passcode) they need, with **Allow commands** and
  **Make read-only** (`devices.setMode`) (#476). Allowing commands is disabled, with the reason,
  for a phone that must pair again with the latest app first. On a daemon from before protocol
  2.171 both buttons are disabled with "This daemon needs an update before you can change this
  phone's mode." and nothing is sent. A refusal is said in plain words.
- **cli:** `orrery devices policy <enrollmentId> commands|read-only [--json]` (#476). It goes
  through the running daemon's `devices.setMode`, so the daemon decides whether it serves commands,
  and refuses, sending nothing, when the daemon does not offer it (a daemon from before protocol
  2.171 needs an update). With no daemon running, `read-only` is applied to the auth directory in
  one transaction that keeps the stored artifact-body grant, and `commands` is refused.
