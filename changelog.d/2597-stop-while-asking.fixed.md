- **daemon:** stopping the daemon, or quitting the app, while an agent waits for a permission or an
  answer no longer ends that step as finished and starts the next one (#2597). The run stays where it
  was and can be resumed, as after any other stop in the middle of a turn. Revoking the credential
  that started a run does the same when a question of that run is open.
