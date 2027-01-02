- **core, cli, daemon:** The mobile companion is experimental and off by default (#472): turn it on
  for one daemon with `experimental: { mobile-companion: true }` in `orrery.config.yaml` or
  `ORRERY_EXPERIMENTAL=mobile-companion`. A phone reaches the daemon through the tailnet ingress,
  which needs the experimental `tailnet-https` flag as well. The flag carries a warning, logged when
  the daemon starts with it on and shown in Settings before a change that turns it on is saved:
  what a paired phone reads, that its API does not expose the secret store, prompts or
  configuration directly, that artifact text an owner grants is sent as written and can contain
  sensitive content, that alerts pass through Apple or Google, that a phone starts read-only and,
  only once the owner allows commands for it, cancels runs and answers gates marked
  `phone: continue-or-stop`, that every other gate is answered on the desktop, and how to revoke a
  lost phone.
  `ORRERY_INCUBATING` no longer reaches it. `orrery devices` reads the workspace's opt-in, so no
  environment variable is needed.
