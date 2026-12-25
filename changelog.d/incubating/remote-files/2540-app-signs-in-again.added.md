- **app:** A saved SSH profile that was signed in before workspace files existed can open them without a
  new setup (#2540). The app has the server issue its sign-in again, with the same preset and
  principal, moves the connection to it and revokes the old one. Stopped halfway, the old sign-in goes
  on working and the next try cleans up. Imported credentials, HTTPS connections and read-only profiles
  are left as they are, and the file's place says which permission is missing. Off behind the
  `remote-files` flag, which has to be on for `orrery` in an SSH session on the server too.
