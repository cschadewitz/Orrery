- **agents:** Hooks have a command runner (#1935, tracking #1950), behind the incubating `hooks`
  flag and called by nothing yet but its tests. It runs a trusted hook's pinned program with an
  argument vector and no shell unless the hook names one (which then runs the program as its
  script, never an inline string), gives it the envelope only on stdin, an allow-listed
  environment and a fresh owner-only scratch directory, reads its secret references after one use
  check, bounds and redacts its output, applies the exit-code and decision contract with each
  event's failure decision, and at its timeout stops the whole process tree (process group SIGTERM
  then SIGKILL on POSIX, `taskkill /T /F` on Windows), reporting an end it did not observe as
  unknown. A daemon-wide slot limit bounds how many run at once. `hooks-acceptance.yml` runs its
  suites on Linux and Windows.
