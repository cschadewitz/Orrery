- **engine:** Feedback lanes and batches (#452), behind the `feedback-triggers` flag. Accepted
  reviews join their pull request's lane and seal into one immutable batch 60 seconds after the
  last and at most 5 minutes after the first, against the head read again just before. Over a
  quota (3 rounds without an approval, 6 batches per pull request per day, 2 active batches per
  repository) the lane holds with the reason and keeps its events. A changed execution profile
  suspends the binding instead of sealing. Lanes are written by compare-and-swap under the
  dispatcher's fence, so a worker that lost its lease cannot write one, and the intake cursor
  (one per workspace and binding) moves only under that lease and while the binding is still at
  the same revision; batches are write-once
  by the digest of their content. Nothing runs the batcher yet.
