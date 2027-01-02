- **app, daemon, protocol:** eval suites can be made and changed in the desktop app (#2476, incubating
  flag `evals`): what is tested, the versions, the cases, the graders, answers and limits, with each
  problem beside its field and the number of trials always on screen. A finished run can become a
  case. Saving changes only what was edited, so comments and order in the file stay, and a save over
  somebody else's change is refused with the draft kept. Unsaved changes outlive a restart of the daemon, and a save whose
  answer is lost is looked up in the file. Protocol 2.177 adds `evals.suites.get`,
  `evals.suites.choices`, `evals.suites.check`, `evals.suites.save` and `evals.cases.fromRun`.
