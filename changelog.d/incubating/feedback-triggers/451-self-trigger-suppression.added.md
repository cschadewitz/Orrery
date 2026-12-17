- **engine:** Self-trigger suppression for feedback triggers (#451): Orrery's own conversation
  comments on a pull request are recognized by the ids recorded from that pull request's
  successful comment effects, or as the exact comment of a comment effect the outbox holds for
  that pull request: posted by the publisher's verified account, with the stored body digest and
  a tag that verifies for that effect there. The author alone never decides, so this holds when
  people and Orrery share one account; a quoted, edited or copied tag does not match. Only
  conversation comments can match. Nothing calls it yet.
