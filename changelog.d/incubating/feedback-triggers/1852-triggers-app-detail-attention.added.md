- **app:** The Triggers view opens a binding to show its pull requests' lanes, their recent
  batches with the dispatch receipt, and each effect's outcome (one with no outcome says "not
  decided yet"); a batch's run opens in the run tree. Attention gains a **Feedback triggers**
  section for suspended bindings and held or uncertain pull requests, with the daemon's reason
  and the lane's run (#1852). Behind the `feedback-triggers` flag.
