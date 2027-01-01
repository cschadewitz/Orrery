- **daemon:** When the login that started a run is revoked while its agent works, the run's log no longer misses the
  last thing that the agent was allowed to do. The record was lost if it was still waiting to be written.
