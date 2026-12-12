- **daemon, protocol:** `dashboard.signin.changed` (#2018, protocol 2.106), behind the
  `daemon-dashboard` flag: a store-wide push to subscribers holding `config.read` whenever the
  browsers waiting for approve-in-app sign-in change (a request made, approved, denied, voided,
  replaced or ended, including by expiry, which the daemon now times itself), so a client re-reads
  `dashboard.signin.pending` instead of polling. It carries no code, listener or address, is sent
  only where `pending` is answered (not `--read-only`), and never reaches a browser session.
