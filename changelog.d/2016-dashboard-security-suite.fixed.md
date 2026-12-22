- **daemon, dashboard:** the dashboard's security pass (#2016). A sign-in or rpc request whose
  body does not arrive within 10 seconds now gets 408 and its connection closed, so a trickled
  body can no longer hold a sign-in limiter slot (or a socket) for the server's 5 minute request
  timeout. The loopback listener now refuses a dashboard request whose socket peer is not a
  loopback address, instead of relying on the bind alone. The page removes bidirectional controls
  and zero-width characters from the run titles, workflow, agent and daemon names it shows. One
  suite now walks every dashboard listener, route and refusal; docs/daemon-security.md gains the
  dashboard threat model with its residual risks, pointing at it.
