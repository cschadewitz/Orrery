- **core, cli, daemon:** The mobile companion is experimental and off by default (#472): turn it on
  for one daemon with `experimental: { mobile-companion: true }` in `orrery.config.yaml` or
  `ORRERY_EXPERIMENTAL=mobile-companion`. A phone reaches the daemon through the tailnet ingress,
  which needs the experimental `tailnet-https` flag as well. The flag carries a warning, logged when
  the daemon starts with it on and shown in Settings before it is turned on: what a paired phone
  reads, that alerts pass through Apple or Google, that a phone starts read-only and answers gates
  or cancels runs only once the owner allows commands for it, and how to revoke a lost phone.
  `ORRERY_INCUBATING` no longer reaches it. `orrery devices` reads the workspace's opt-in, so no
  environment variable is needed.
