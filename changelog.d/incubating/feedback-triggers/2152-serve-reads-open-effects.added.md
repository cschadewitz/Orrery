- **cli, engine, core, app:** Feedback triggers (#2152): with the flag on, `orrery serve` answers
  `triggers.list`, `triggers.get` and `triggers.changed` from the stores the pipeline writes, read
  without writing, with the poller's health and a change for each lane a cycle moved. An effect
  left open that will not settle on its own (an uncertain comment, or a push whose resend is
  refused, as on the hold path after a crash) is named on its `publishing` lane, and Attention
  lists it. `intake.list`, `intake.get` and `triggers.setEnabled` are not served yet.
