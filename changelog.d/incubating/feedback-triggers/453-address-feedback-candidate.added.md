- **engine/agents:** `address-feedback` prepares and verifies with the repository binding's own
  fixed commands as command steps (#1852). Each runs under a per-run grant: right before it runs,
  the run, its binding revision and the exact argv are checked again. No standing allow rule runs
  it, and a deny in the agent's policy still wins. After the agent, a trusted snapshot node records
  the checkout as one git tree on exactly the batch's head and refuses a moved HEAD. Verify checks
  that the checkout is that tree before and after its commands. The candidate node commits exactly
  that tree with `git commit-tree`, a fixed identity, the snapshot's recorded time and batch and
  run trailers. The commit is pinned under the run's own ref, which is created only if absent. A
  retry makes the same commit again from the run's record; it never adopts one by its labels. A
  failed verify, an empty change or a checkout that changed during verify records no candidate,
  with the reason. The agent never commits and nothing pushes; nothing starts the workflow yet.
  Incubating, not a certified guard.
