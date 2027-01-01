- **app:** The Runs surface has a **Triggers** view beside **Board** (#1852) against a daemon that
  lists the trigger reads: each enrolled repository with its state, source health, intake counts and
  lane counts, with **Pause** and **Resume** where the daemon offers `triggers.setEnabled`. Behind
  the `feedback-triggers` flag; `orrery serve` does not offer `triggers.setEnabled` yet, so pause
  and resume are `orrery triggers disable` and `enable` for now.
