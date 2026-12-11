- **core, daemon, cli:** Workflows can put agent steps in collaboration groups (#373): a
  `collaboration` section in `orrery.config.yaml` names the groups and the workspace's mailbox
  limits, an agent node's `collaboration` selects its groups, actions, inbox turns and steering,
  one resolver checks it at load, launch preview and launch with errors that name the field, and
  its digest joins the run's provenance. A new `peers.use` permission (owner preset while the flag
  is on, or `orrery auth issue --peers`) says whose runs may collaborate. Off behind the
  `peer-collaboration` flag.
