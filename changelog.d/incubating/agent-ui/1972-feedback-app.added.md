- **app:** With the `agent-ui` flag on, the Views surface has Comment and Compare (#1972).
  Comment, offered where the daemon lists `ui.feedback.list`, makes every block of the open
  view a target reachable by keyboard and named by its component and label, lists the comments
  in the docked panel and marks each block with how many open comments sit on it. A comment is
  written on the revision on screen and on the block chosen, or on the whole view; one whose
  block another revision does not have is shown on the whole view. A comment a revision says
  it addresses says which revision and stays open until the person resolves it; nothing
  reopens one. Compare draws two revisions of a view side by side under a list of the blocks
  added, removed and changed, by id, with the changed props named. Neither changes which
  revision a person sees. A comment's draft, the revision it is written on and Resolve belong
  to the daemon and the grant of access they were begun under: on a switch of daemon or a new
  grant the comments are read again, the draft is let go, and a comment or resolve from a
  screen read before is refused with nothing changed. A draft is bound to the grant it was
  begun under and never takes up another: emptied and begun again before the app has cleared
  its screen for a new grant, it is still the old grant's and is refused.
