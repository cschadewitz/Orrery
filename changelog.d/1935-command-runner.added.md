- **agents:** Hooks have a command runner (#1935, tracking #1950), behind the incubating `hooks`
  flag and called by nothing yet but its tests. It runs a trusted hook's pinned program with an
  argument vector and no shell unless the hook names one (which then runs the program as its
  script, never an inline string), gives it the envelope only on stdin, an allow-listed
  environment and a fresh owner-only scratch directory, reads its secret references after one use
  check, bounds and redacts its output, and applies the exit-code and decision contract with each
  event's failure decision. It reads a hook's decision only after its program has exited, both
  output pipes have closed and a scan of the kernel's process table found nothing it started still
  running (by session, process group, environment or working directory, so a descendant that
  closed its pipes or called `setsid` is found); anything found is a failure (`left-running`) and
  is stopped. That scan is an observation, not containment: a descendant that leaves the session
  and group and drops both markers is missed. So every result's `completion` is at most
  `observed`, which is provisional, and `requireVerifiedCompletion`, which the dispatcher must
  pass a result through, refuses everything but `verified`, which no route gives until #2073. At
  its timeout it stops what it finds of the hook's (SIGTERM, then SIGKILL), reports an end it did
  not see as `unknown` and then keeps the scratch directory. It runs command hooks only on Linux
  and refuses them on Windows, macOS and elsewhere. A daemon-wide slot limit bounds how many run
  at once. `hooks-acceptance.yml` runs its suites on Linux, and on Windows checks the refusal.
