- **app:** The workflow editor sends **Review and publish**, **Publish**, **Discard draft** and
  **Dry run** only to the daemon the draft on screen came from. If the app moved to another daemon
  with a copy of the same draft, they could act on that one. The draft bar says when nothing was sent.
