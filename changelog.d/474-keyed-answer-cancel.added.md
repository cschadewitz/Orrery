- **daemon:** `operator.answer` and `operator.cancel` take an optional retry key (#474). A
  resubmit with the same key and body answers the original receipt, a changed body is
  `RETRY_CONFLICT`, and the claim is kept in the admission retry journal, so a lost reply or a
  crash never answers or cancels twice. `operator.commandStatus` looks a keyed command up by its
  key without applying it. `inputs.list` and `operator.page` send a `presentationRevision` for
  each durable gate; an answer that carries one is refused with `INPUT_STALE`, under the run's
  writer lease, when the question changed. Calls without a key are unchanged. Protocol 2.125.
