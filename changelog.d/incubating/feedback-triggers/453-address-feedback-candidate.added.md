- **engine/agents:** `address-feedback` prepares and verifies with the repository binding's own
  fixed commands as command steps (#1852). Each runs under the trusted-step grant: right before it
  runs, the run, its binding revision and the exact argv are checked again. No standing allow rule
  runs it, and a deny in the agent's policy still wins. After the agent, a trusted snapshot node
  records the checkout as one git tree on exactly the batch's head and refuses a moved HEAD. Verify
  runs in a fresh checkout of exactly that tree beside the run's own, never in the agent's, after
  running prepare there again; each check runs only while that checkout holds the snapshot, and its
  receipt records its exact argv, the tree, its exit code and the tree after it. A check that
  changed the files it checked fails the run. The candidate node commits exactly
  that tree with `git commit-tree`, a fixed identity, the snapshot's recorded time and batch and
  run trailers. The commit is pinned under the run's own ref, which is created only if absent. A
  retry makes the same commit again from the run's record; it never adopts one by its labels. A
  failed verify, an empty change or a receipt not on the snapshot's tree records no candidate,
  with the reason. Every receipt and candidate is marked `assurance: "provisional"` (the candidate
  artifact is `v: 2`): the verify checkout is writable, ignored inputs are not bound, and an
  unchanged tree does not show what a check read, so a passing verify is not proof and the
  candidate is not usable for publication. The agent never commits and nothing pushes; nothing
  starts the workflow yet. Incubating, not a certified guard.
