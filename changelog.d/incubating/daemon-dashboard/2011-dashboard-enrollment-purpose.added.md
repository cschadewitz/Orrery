- **cli, daemon, protocol:** remote enrollment has a purpose (#2011, protocol 2.153), behind the
  `daemon-dashboard` flag. `orrery remote enroll <id> --dashboard`, and `remotes.enroll` with
  `purpose: dashboard`, have the remote issue this daemon a second credential from the
  `dashboard` preset over the same pinned ssh: read-only, expiring (90 days, or `--expires-at`),
  with its own record, generation file and pending-revoke journal beside the delegation ones, so
  either is revoked or renewed without the other. Enrollment keeps it only if it holds nothing
  but reads, and takes no saved or pasted credential for this purpose. `remotes.list` rows carry
  each such purpose's state (credential id and expiry, never a token). A remote without the
  preset makes enrollment fail with a clear refusal and nothing saved. The delegation files are
  unchanged, so an earlier release still reads them. The mechanism is one table of purposes; the
  hub's reader (#2012) and the coordinator's linked daemons (#1897, #1898) use it. The hub sends
  that credential only to the workspace it enrolled: with the flag on, a daemon answers a
  workspace proof without a credential (`POST /link/proof`, a keyed value that names nothing, answered only
  to a loopback peer and at most 60 times a minute),
  and a member that serves another workspace, lacks the credential's record or cannot answer is
  not sent the credential. What the member grants the credential is checked again on every
  connection, before any read.
