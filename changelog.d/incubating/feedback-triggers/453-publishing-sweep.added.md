- **engine, daemon:** The publishing sweep (#453, #454): lanes whose run ended are published
  through the outbox and leave `publishing` only when every effect of their batch is settled; a
  pending or uncertain effect keeps the lane occupied and the next sweep reconciles it. A held or
  refused push holds the lane with its reason; a branch that moved frees it to start over. The
  run's evidence is read from its report and candidate artifacts. Each sweep publishes at most
  a page of lanes, rotating within the process (not across restarts); it reads the whole lane
  listing. Every run's verify receipts and candidate are provisional today (#2041), so every
  push is held with `verify-provisional` and the comment claims no verification; a push left
  open by a crash is only read, never sent again, on that evidence. Nothing is published until
  verify inputs are independently bound (#453). Not started by the daemon yet.
