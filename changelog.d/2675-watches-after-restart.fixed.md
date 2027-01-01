- **coordinator:** Watches and mandates set in the app, or by the CLI on the daemon's own machine, carry
  on after the daemon restarts (#2675). They were listed as active but did nothing, because the local
  owner's credential is a new one at each start. Revoking the credential they were set under still ends
  them, also once a restart has replaced it.
