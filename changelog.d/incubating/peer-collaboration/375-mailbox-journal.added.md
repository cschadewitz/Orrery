- **store:** Peer mailboxes have a store seam of their own (#375): one append-only journal per
  collaboration scope on the shared durable inbox base, every append checked by the mailbox
  reducer before it is written, files on the file and SQLite backends alike, and a
  `mailbox.durable` capability that the peer service will require before peers may collaborate. Off behind
  the `peer-collaboration` flag.
