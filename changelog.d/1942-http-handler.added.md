- **agents, engine:** Hooks have an `http` handler (#1942, tracking #1950), behind the incubating
  `hooks` flag and constructed by nothing in `orrery serve` yet. It posts a hook's envelope only to
  a URL that matches `hooks.http.allowedUrls` (empty by default, so nothing is allowed until the
  owner lists it), checked when the configuration is validated and again at every send; `https`
  unless the host is loopback, no user or password in the URL, no redirects, a fresh verified TLS
  connection with no fallback to plain http, and an answer of at most 64 KiB. Each request carries
  `Orrery-Delivery: <deliveryId>` and, with a signing key, `Orrery-Signature: sha256=<HMAC>` over
  the exact body. Secrets named in headers or as the signing key go through the same `secret.use`
  check as a command hook's `env` and are never recorded. At a gate a `200` body is the decision,
  read by the command hook's schema, or a `204` is no objection; anything else counts as the gate's
  failure decision, so an `http` hook only ever tightens. Observe deliveries go through the effect
  outbox: each attempt's intent is durable before the request and exactly one outcome follows, and
  after a restart an attempt whose outcome is unknown is redelivered once under the same
  `Orrery-Delivery` id, while one whose answer was recorded is not sent again. An `http` hook's
  trust covers its URL, its headers (secret ids, never values) and its signing key's id.
- **core:** `hooks.http.allowedUrls` is now enforced: a daemon, workflow or node `http` hook whose
  URL it does not take, or that is plain `http` to a host other than loopback, is refused when the
  configuration is validated. An `http` hook's headers may not set `Host`, `Content-Length`,
  `Content-Type` and the other headers that frame the request.
