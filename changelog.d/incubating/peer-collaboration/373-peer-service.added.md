- **engine:** Peer participants and their mailboxes are served (#373, #375): one `PeerService`
  over the scope's mailbox journal registers an agent step whose node selects `collaboration` once
  its session opened, keeps a retried or replaced session the same participant at the next
  generation (the old one's calls are refused as stale), discovers peers in shared groups only,
  admits, claims, confirms, releases, acknowledges, waits and cancels with every rule checked
  against the journal, asks the run owner's live grant at each operation, and lets the
  participant go when the step ends. Off behind the `peer-collaboration` flag.
