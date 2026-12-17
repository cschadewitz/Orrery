- **engine:** A direct admission (`runs.admit`) interrupted after its run was created and before
  the run's execution policy was published is now accepted when it is reconciled, instead of
  staying a recoverable failure that needs a person. Admission reserves the policy before it
  creates the run, as checkpoint attempts already do, and reconciling publishes only that
  reservation. A run created without one (by an earlier version) still fails closed.
