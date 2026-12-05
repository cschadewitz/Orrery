- **cli:** `orrery remote add <machine> --tailnet` carries on after the install with `--pool ID`
  (or `--join`), `--repo DIR` and `--agent ID`: it adds the machine to this workspace's
  `remotes[]` and pool without YAML, enrolls it with the host keys just confirmed, pushes the
  repository and installs and signs in the agents. Each finished step is journaled, bound to the
  node, account, directory and host keys confirmed, so a re-run resumes and never reuses a step
  on a different machine (#1233).
