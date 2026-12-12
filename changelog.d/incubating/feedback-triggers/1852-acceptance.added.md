- **daemon, cli:** Feedback triggers' end-to-end acceptance (#1852): a review on a fake GitHub is
  journaled, batched, admitted once as the trigger principal, addressed in an owned root worktree,
  verified and committed, and its push is held (`verify-provisional`) with one summary comment.
  The run a dispatcher admits now starts executing at once: the dispatcher's lease and lane check
  guards the admission call only, no longer the later start of the accepted run, which had waited
  for the recovery sweep. The feature page says plainly what is proven, what `orrery serve` does
  not start yet, and that nothing is published until verify inputs are bound.
