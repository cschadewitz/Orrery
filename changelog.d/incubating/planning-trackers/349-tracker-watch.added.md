- **cli:** `orrery trackers watch` syncs every tracker that is on, now and every 15 minutes, until you
  stop it. One that fails is reported and tried again, and a token that reached GitHub's rate limit is
  left alone until the limit ends.
