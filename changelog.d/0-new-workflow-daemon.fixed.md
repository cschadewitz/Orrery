- **app:** An open **New workflow** or **Duplicate** sheet creates its draft, and adds its folder to
  the configuration, only on the daemon it was opened on. If the app moved to another daemon
  meanwhile, they could go to that one. The sheet now says to close it and start again there. The
  workflow list is read again on the other daemon, so **Duplicate** never offers the first one's.
