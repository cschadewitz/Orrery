- **cli, store, core:** `orrery trackers` adds a GitHub repository, previews what importing its issues
  would do, and, once turned on, keeps them in sync. An interrupted import goes on from where it was.
  Its token is a secret pinned with the new purpose `tracker-source`. Nothing is written to GitHub,
  and nothing it reads is put in a plan or starts an agent.
