- **daemon, protocol, cli, dashboard:** approve-in-app sign-in (#2018, protocol 2.156), behind the
  `daemon-dashboard` flag. The sign-in page can "Ask the owner" instead of pasting a credential:
  it shows an 8-character code, and the owner approves it with `orrery dashboard approve <code>`
  (or `deny`), seeing waiting browsers with `orrery dashboard pending`. Approval issues a fresh
  read-only credential (`dashboard`, or `--preset viewer`; 7 days unless `--expires-at`) bound to
  the browser that asked, whose token nobody sees; the session is an ordinary one, listed and
  revocable like any other. `dashboard.signin.pending` (`config.read`), `dashboard.signin.deny`
  (`config.write`, audited) and `dashboard.signin.approve` (`permissions.grant` and `config.write`,
  every grant it issues and an unrestricted scope, rechecked right before it issues; audited). A request lasts 5 minutes, at most 5
  wait, asking is rate-limited, and three wrong codes void it. Absent on `--read-only`; not a
  browser session's.
