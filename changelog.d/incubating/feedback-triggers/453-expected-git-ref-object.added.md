- **engine/protocol:** `runs.admit` takes `expectedGitRefObject` with a `gitRef` (protocol 2.78,
  #1852): the admission ends with the final `GIT_REF_MOVED` unless the ref names exactly that
  object. In-process composition can also allow a run's own ref for that one admission beyond
  `workspace.allowedRefs`, recorded with the admission; the wire never sets it. Nothing uses the
  allowance yet; it is for the `feedback-triggers` dispatcher.
