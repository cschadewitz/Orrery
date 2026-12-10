- **engine:** Publication gates for feedback triggers (#453): before a candidate is pushed, every
  verify step must have passed, the candidate must be exactly the recorded commit with the
  batch's head as its only parent, the ref must be the pull request's own unprotected branch, no
  protected path (`.github/**`, Orrery config and agent permission files, git attributes and
  submodules, and the binding's own patterns), symbolic link or submodule may change, the diff
  must be within its bound and carry no secret value the daemon can read, and the binding and
  pull request must still be current. A refusal is held in the effect outbox with its reason, and
  nothing is pushed. Nothing calls the gates yet.
