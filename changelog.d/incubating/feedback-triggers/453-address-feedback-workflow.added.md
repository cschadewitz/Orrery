- **engine:** A shipped `address-feedback` workflow (#1852): `custom:feedback-load` puts a sealed
  batch's review text in front of one agent as protected values (the public log shows
  `[REDACTED]`), and `custom:feedback-report` checks the agent's answer against the batch, one
  status per item, joins the verify step's own receipts (one per verify vector of the binding) and
  writes the report. Both nodes refuse any run that a feedback trigger principal did not admit, a
  batch sealed under another binding revision or profile, a profile that no longer verifies, and
  any item whose text is not exactly what the batch sealed (its content digest). They refuse to run
  at all until a daemon with the `feedback-triggers` flag binds them; nothing does yet. Incubating,
  not a certified guard.
