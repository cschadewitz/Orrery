- **engine:** Publication of a finished feedback run (#453): the gates, the push and the
  summary comment for one batch, each once through the effect outbox. The comment waits until the
  push is settled, and a batch is complete only when every effect has a settled outcome; calling
  it again (the reconcile sweep) never publishes twice. Not wired into the daemon yet.
