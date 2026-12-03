- **store:** The user-memory home has its own backup and restore (#1394): one owner-only file
  holding the home's owner, identity and journal, taken without stopping writers and restored
  whole into an empty place for the same principal. Store backups do not include the home.
