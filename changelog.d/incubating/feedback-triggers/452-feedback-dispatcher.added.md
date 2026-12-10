- **engine, daemon:** Feedback dispatch (#452), behind the `feedback-triggers` flag. Each sealed
  batch is admitted once through the existing direct admission, as the binding's trigger
  principal in the daemon's workspace, with the pull request's head branch allowed for that one
  admission and the head the batch was verified against as the expected object. The command and
  an idempotency key derived from the batch are stored before admission is asked: a lost answer
  or a restart replays them and gets the original admission back, a changed command under the
  key is a conflict and no run, and of two dispatchers on one lane only one asks. A moved head
  returns the batch's events to the lane; a revoked principal or changed profile suspends the
  binding. Nothing runs the dispatcher yet.
