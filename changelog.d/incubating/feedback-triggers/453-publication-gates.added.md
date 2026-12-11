- **engine:** Publication gates for feedback triggers (#453): before a candidate is pushed, each
  of the binding's verify commands must have a passing receipt recorded by the run's command step,
  by its exact argv and for the candidate's own tree, and marked `input-bound` (a receipt whose
  assurance is missing, unknown or `provisional` is held; nothing records `input-bound` yet, so
  today every candidate is held); the candidate must be exactly the recorded
  commit with the batch's head as its only parent; the ref must be the pull request's own
  unprotected branch; no protected path (`.github/**`, Orrery config and agent permission files,
  git attributes and submodules, and the binding's own patterns), symbolic link or submodule may
  change; the diff must be within its bound and carry no secret value the daemon can read; and
  the binding (at the batch's revision) and the pull request must still be current. A refusal is
  held in the effect outbox with its reason, and nothing is pushed. Nothing calls the gates yet.
