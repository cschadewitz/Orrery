- **core, engine, daemon, protocol, app, cli:** the runs of an eval trial are marked and kept out of
  the way (#2465, protocol 2.173, incubating flag `evals`). The mark names the experiment, trial,
  case, variant and repeat, and child runs carry it. Run lists, the attention list, counts, search,
  the dashboard and the phone leave trials out; `runs.list` and `inputs.list` show them with
  `evalTrials`, `orrery runs` with `--eval-trials`, and naming a run always reads it. A trial gets no
  project memory and teaches it nothing, and cannot delegate a step to another daemon. Only the daemon can mark a run. Nothing starts a trial yet.
