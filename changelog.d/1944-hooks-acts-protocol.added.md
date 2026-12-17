- **protocol:** The owner's hook acts on the wire (#1944, tracking #1950), behind the incubating
  `hooks` flag, numbered from the hooks branch's block. 2.132: `hooks.trust` (in two steps: without
  `reviewed` it answers the review and trusts nothing; with it, exactly that or `REVISION_STALE`)
  and `hooks.revoke`, under the owner-only `hooks.trust` permission and audited by reference and
  digests, and the error codes `HOOK_UNTRUSTED`, `HOOK_REFUSED` and `HOOK_BLOCKED`. 2.133:
  `hooks.test`, one run of a trusted hook against a fixture or recorded event through the
  delivery's launch checks, runner and containment, its decision reported from a verified end only
  and never applied. A test runs the real program and may have external effects; recording nothing
  and changing no gate does not make it an effect-free preview. It runs only after an
  authoritative writable-roots check (live sessions' roots included), with no fallback to the
  configuration's roots: a missing or failing check is `HOOK_REFUSED` (`writable-roots-unavailable`)
  before anything starts, and a daemon without that check does not offer `hooks.test`. 2.134: `hooks.deliveries.list` (`config.read`; a run's deliveries only to a
  caller that may read the run) and `hooks.deliveries.retry` (`hooks.trust`; a failed delivery
  back to pending under its own `deliveryId`). With the flag off none is in `hello.methods` and
  each answers `PROTOCOL_METHOD`; the acts are absent from a `--read-only` daemon.
- **daemon:** With the `hooks` flag on, `orrery serve` answers these methods except `hooks.test`
  and sends `hooks.changed` when trust is granted or revoked, or a delivery retried, through it. It
  still dispatches no hooks live, and it does not offer `hooks.test` (absent from `hello.methods`,
  `PROTOCOL_METHOD`) until it can supply the authoritative writable-roots check.
- **store:** The hook journal can reopen a `failed` delivery with an attempt left
  (`hook.delivery.reopened`, a new round under the same delivery id).
