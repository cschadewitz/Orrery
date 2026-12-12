- **ci:** Hooks acceptance and red-team suite (#1948, tracking #1950), behind the incubating
  `hooks` flag. `hooks-acceptance.yml` now runs on every push to and pull request into
  `feature/hooks`, on Ubuntu 24.04 (cgroup, pid namespace, neither) and Windows, every promise's
  suite: trust and TOCTOU, the runner's exit paths, gates that never widen across every event,
  held decision and answer, at-least-once delivery under a real SIGKILL of a dispatcher process,
  and `http` signing checked by the receiver on the redelivery too. Nine red-team fixtures
  (payload injection, edits to a hook or to the trust file, a hook linked into a workspace, hooks
  shipped by a repository, malformed and oversized output, a hook that forks and exits, a secret
  in every payload field, a daemon killed mid-delivery) are listed in `docs/hooks.md` with their
  expected outcomes. One end-to-end run drives the pinned Claude Code on the Claude Agent SDK route
  with a scripted stand-in model and hooks built in the test harness only. The command runner now
  refuses a NUL in a program path, argument or `env` value before anything starts, where it used
  to start the holder and wait out the hook's timeout.
