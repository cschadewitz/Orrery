- **cli:** `orrery eval run`, `show`, `resume`, `cancel`, `grade` and `case`: run an experiment
  after saying how many trials it is and which judges are sent what, and read its report as Markdown
  or JSON, with the step that made a trial's run fail. Go on with an experiment that stopped, end it,
  grade it again, or turn a finished run into a case. For CI, `--min-pass-rate` and `--not-worse`
  have their own exit codes for a failure, a result that is not clear and an experiment that is
  incomplete. `plan` and `run` say when a suite has too few repeats for any variant to come out better.
