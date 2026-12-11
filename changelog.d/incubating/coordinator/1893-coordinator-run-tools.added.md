- **daemon:** The coordinator's run tools (#1893, protocol 2.87, incubating flag `coordinator`):
  `start_workflow`, `submit_request`, `cancel_run`, `continue_run`, the reconcile tools and a new
  `resume_run` reach the daemon only as approved actions, made as the approver under the preflight
  guards the person approved. A run admitted through the coordinator records the workspace, thread
  and action it came through (`coordinator` on `runs.admit` and the operator admission and Request
  commands, announced in `hello.admitFields`), shown on its run view and as a line in its timeline.
  The daemon marks it `verified` only when its own coordinator made the call; a linked caller's
  statement is recorded and shown as `caller-reported`, never as a run started through the
  coordinator. The record grants nothing; only the coordinator's own execution path may name this
  daemon's threads.
