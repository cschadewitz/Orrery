- **protocol, daemon, cli:** the daemon runs eval experiments (#2474, protocol 2.174 to 2.176,
  incubating flag `evals`). `evals.suites.list`, `evals.experiments.list`, `evals.experiments.get` and
  `evals.trials.list` read them, `evals.plan` says exactly what a start would run and which judges it
  would send what, and `evals.start`, `evals.cancel` and `evals.regrade` act. A start is refused if the
  suite, the number of trials, a workflow or a judge has changed since it was shown. An experiment goes
  on when the app closes and is picked up when the daemon starts again. Only a person can start one.
