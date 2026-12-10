- **daemon:** Each enrolled repository gets a restricted trigger principal (#449),
  `feedback-trigger.<bindingId>`, issued by `orrery triggers enroll` with exactly `runs.start`,
  `runs.read`, `artifacts.read` and `runs.control` on the binding's one workflow and its own runs,
  and recorded in the binding. Its token is never kept. Before each admission the daemon re-reads
  the credential; revoked, rotated, expired or widened, it is refused as `principal-revoked`.
  Unenrolling revokes it. Behind the `feedback-triggers` flag.
