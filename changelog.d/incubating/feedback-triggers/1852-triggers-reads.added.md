- **protocol, daemon:** Feedback triggers can be read over the daemon (#1852, protocol 2.79):
  `triggers.list` and `triggers.get` show each enrolled repository's state, its source's health,
  its intake counts and its lanes, with each recent batch's dispatch receipt and effects, and
  `triggers.changed` says when one moved. Both are paged and bound each answer to 256 KiB,
  counting whatever a view leaves out. Two new permissions, `triggers.read` and
  `triggers.manage`, are stored apart from the others so an older release grants neither. The
  reads never write and carry ids, digests, counts and reason codes, never reviewer text, tokens
  or secret ids. Nothing serves them yet: the methods appear only with the `feedback-triggers`
  flag on and the trigger stores wired.
