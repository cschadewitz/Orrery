- **cli:** `orrery remote add --tailnet` carries on after the install on a Windows server too:
  `--join`, `--pool`, `--remote-id`, `--repo` and `--workflow` work there, as do `remote push-repo`
  and `remote copy-workflows`. In the app, a Windows server's pushed repositories are listed and
  **Copy to configuration** copies workflows to it. `--agent` is still Linux only (#2415,
  experimental `tailnet-hosts`).
