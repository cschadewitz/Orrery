- **daemon, cli:** A `coordinator` credential preset and a coordinator enrollment purpose (#1897,
  incubating flag `coordinator`). `orrery auth issue --preset coordinator` issues a credential that
  reads runs, artifacts, workflows, plans and agents and nothing else: no start, control or answer
  until the remote can check an approved action itself, and no configuration, standing-rule, secret,
  memory or maintenance grant; `--permission` only narrows it.
  `orrery remote enroll <id> --coordinator` has a configured remote issue this workspace's
  coordinator such a credential over the pinned ssh, refuses one the remote reads as anything
  broader, and keeps it in its own record, token file and pending-revoke journal beside
  delegation's. `orrery remote unenroll <id> --coordinator` takes it back without touching
  delegation.
