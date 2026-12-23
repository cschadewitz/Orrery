- **daemon:** The coordinator's run tools (#1893, protocol 2.87, experimental flag `coordinator`):
  `start_workflow`, `submit_request`, `cancel_run`, `continue_run`, the reconcile tools and a new
  `resume_run` reach the daemon only as approved actions, made as the approver under the preflight
  guards the person approved. A run admitted through the coordinator records the workspace, thread
  and action it came through, shown on its run view and as a line in its timeline. The daemon
  records it `verified` from its own coordinator's approved action; the public operator admission
  and Request commands (and their MCP tools) take no such field. `runs.admit` takes a linked
  caller's statement (`coordinator`, announced in `hello.admitFields`), recorded and shown as
  `caller-reported`, never as a run started through the coordinator. The record grants nothing; only the coordinator's own execution path may name this
  daemon's threads.
