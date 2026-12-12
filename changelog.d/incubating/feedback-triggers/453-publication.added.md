- **engine:** Publication of a finished feedback run (#453): the gates, the push and the
  summary comment for one batch, each once through the effect outbox. Every push and post is
  authorized again at its boundary by the binding (at the batch's revision) and the pull request
  as they are then; a refused new effect is held, and an effect already in flight is only read,
  never retried without that authority. The comment waits until the push is settled, and a batch
  is complete only when every effect has a settled outcome; calling it again (the reconcile
  sweep) never publishes twice. Not wired into the daemon yet.
