- **engine:** Self-trigger suppression for feedback triggers (#451): Orrery's own pull request
  comments are recognized by the ids recorded from successful comment effects, or by an effect
  tag that verifies under the daemon's key for the exact comment. The comment's author is never
  used, so this works when people and Orrery share one account. A quoted or edited tag does not
  verify. Nothing calls it yet.
