- **daemon/cli:** A containerized daemon can be reached through a proxy socket (#1863):
  `orrery serve --proxy-socket <socket>` opens the tailnet ingress listener for a TLS sidecar
  sharing the socket's private directory, with the same socket and request rules, no app
  capability gate and no local Tailscale check. The sidecar's private ingress, forwarded scheme
  and forwarded client address are its deployment requirements, not something the socket can
  check. Off behind the `docker-images` flag.
