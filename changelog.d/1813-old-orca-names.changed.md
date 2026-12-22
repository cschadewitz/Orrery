- **rename:** names from before the rename to Orrery are no longer read: `ORCA_*` variables,
  `orca.config.*` found by discovery, `${ORCA_RELEASE}`, `type: orca-daemon`, `orca://` links and
  the old feed-token folder. A leftover config name or placeholder is refused with the new name to
  use, and ignored variables are named on stderr. The store and desktop settings still
  move once by themselves, also straight from 0.8, and a workspace's saved permission rules and
  pinned SSH host keys keep working where they are. See
  [Renaming from ORCA](docs/UPDATING.md#renaming-from-orca) (#1813).
