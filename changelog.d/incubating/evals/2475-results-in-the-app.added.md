- **app, design:** an Evals surface in the desktop app (#2475, incubating flag `evals`), shown only
  while the daemon offers evals. It lists the suites and their experiments, and an experiment leads
  with whether a version is better, worse or not clear, then the versions side by side and a grid of
  cases by version. A cell opens its trials with their grades and reasons, a trial opens its run, and
  two trials of a case can be compared. An experiment can be started, after its trials, limits and
  judges are shown, continued and cancelled.
