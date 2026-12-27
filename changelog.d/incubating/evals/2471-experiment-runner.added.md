- **engine:** run an eval experiment: every trial is a real run from the pinned configuration,
  workflow and commit, in a checkout of its own or one at a time in a shared workspace. The suite
  answers only the workflow's own gates, and anything else that needs a person stops the trial. It
  keeps to the suite's limits, can be cancelled, goes on after a restart without starting a trial
  twice, and can grade a trial again without running it. No command or screen starts one yet.
