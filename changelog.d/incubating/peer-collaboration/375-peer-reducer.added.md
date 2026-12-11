- **core:** The peer mailbox journal has its reducer (#375): every event is checked against the
  state it follows (registration, generations, admission, claim, receipt, acknowledgment, cancel,
  expiry, undeliverable and failed deliveries), refusals are typed, the configured limits and
  idempotency keys are checked when an event is proposed, and a stored journal always replays.
  Off behind the `peer-collaboration` flag.
