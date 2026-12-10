- **engine:** A shipped `address-feedback` workflow (#1852): `custom:feedback-load` puts a sealed
  batch's review text in front of one agent as protected values (the public log shows
  `[REDACTED]`), and `custom:feedback-report` checks the agent's answer against the batch, one
  status per item, joins the verify results and writes the report. Both nodes refuse any run that
  a feedback trigger principal did not admit, and refuse to run at all until a daemon with the
  `feedback-triggers` flag binds them; nothing does yet.
