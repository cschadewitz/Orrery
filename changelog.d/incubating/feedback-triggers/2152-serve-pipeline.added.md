- **cli, store:** Feedback triggers (#2152): with the flag on, `orrery serve` now runs the batcher,
  dispatcher, recovery sweep and publishing sweep beside the intake poller, under a
  `feedback-dispatch` lease with a durable lane fence per holding, and idles holding no lease while
  no repository is enrolled. Every push is still held (`verify-provisional`); the publish token is
  never given to git. The acceptance tests and failure matrix run this composition.
