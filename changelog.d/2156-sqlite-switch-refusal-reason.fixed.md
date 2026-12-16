- **app:** When Switch to SQLite (or back to files) is refused before anything stops, Workspace
  storage now says why, for example "Workspace is busy: a workspace is being opened", and the
  app's log records it. Before, every refusal showed the same generic message.
