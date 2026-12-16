- **engine, daemon:** Feedback dispatch (#452), behind the `feedback-triggers` flag. Each sealed
  batch is admitted once through the existing direct admission, as the binding's trigger
  principal in the daemon's workspace, with the pull request's head branch and the head the batch
  was verified against allowed for that one admission. The command and an idempotency key derived
  from the batch are stored before admission is asked. A dispatched batch is then reconciled by
  looking the key up, read only: a lost answer or a restart gets the original admission back, and
  a new admission is asked only when nothing is claimed and every check passes again on the
  binding as it reads now. Just before the call and at each authorization step, the dispatcher's
  lease, the binding's revision and the profile are checked again, so a lost lease or a binding
  paused, revoked or changed in between admits nothing. A moved head or a changed intent returns
  the batch's events to the lane; a revoked principal or changed profile suspends the binding.
  Nothing runs the dispatcher yet.
