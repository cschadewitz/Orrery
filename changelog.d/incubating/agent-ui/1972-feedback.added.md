- **daemon:** With the `agent-ui` flag on, a person can comment on their own agent-designed
  views (#1972, protocol 2.143): `ui.feedback.add`, `ui.feedback.list` and `ui.feedback.resolve`.
  A comment is anchored to the revision it was written on and optionally to one of its
  components, is kept in the view's journal so it survives a restart, and is always recorded as
  the person's own. Writing and resolving a comment need the person's own grant, `ui.manage`: a
  credential that may only propose (`ui.read`, `ui.propose`) reads the comments and is refused
  both. A new revision can name the open comments it addresses, which marks them
  "addressed in revision n" and leaves them open: only the person resolves a comment. Each view
  summary carries how many comments are still open. Anyone else's view, and its comments, answer
  as one that does not exist. A view holds up to 200 comments of at most 1000 characters each.
