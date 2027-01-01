- **app:** the main process fetches files of runs in the background (#2537): in 1 MiB pieces over
  the connection the app already has, direct or through an SSH profile, at most three at a time, so
  other calls keep answering. A dropped connection asks again only for what is missing, and a jump
  in a video fetches only that part. The window shows them from an `orrery-file:` address that
  works for that window and connection alone. Files whose SHA-256 matched are kept in the app's
  data folder, up to 1 GiB, least recently used out first; what only one connection held is
  deleted when it is removed, signed out or refused. Off behind the `remote-files` flag.
