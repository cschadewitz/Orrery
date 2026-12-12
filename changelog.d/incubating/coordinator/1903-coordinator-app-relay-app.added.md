- **app, protocol, daemon:** The app relay's app side (#1903, incubating flag `coordinator`, in
  protocol 2.90). A per-remote switch in the File menu, off by default and kept by the remote's
  verified workspace id, lets the focused remote daemon's coordinator reach this computer's bundled
  daemon through the app. The app issues the relay's read-only `coordinator` credential from its own
  daemon (`coordinator.relay.credential`, new), keeps it in the main process only, checks every
  relayed call again (allowlisted reads, this computer's store, the switch and the focused remote)
  and revokes the credential when the relay ends; a relay that drops is reported and tried again. A
  coordinator's start of a workflow on this computer (`coordinator.relay.start`, new) is asked again
  in the app, in a scrolling review over its window, with every detail shown whole (Start only once
  the person has scrolled to the end; a request too large to review is refused, never cut; with no
  window to ask in it is refused), and, only if the person approves what was shown there, started with
  the app's own credential
  under a key derived from the action, recording which coordinator thread and action asked; deny and
  expiry (the remote's, capped at the protocol's approval window from receipt) start nothing and are
  reported as such.
