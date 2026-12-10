- **core:** The coordinator agent has a decision record (ADR 0013) and an incubating flag,
  `coordinator`: a chat coordinator in the daemon that reads runs freely and changes nothing
  without a person's approval or a bounded mandate. Nothing uses the flag yet; it is off unless a
  developer sets `ORRERY_INCUBATING`.
