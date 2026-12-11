- **protocol:** The owner's hook acts on the wire (#1944, tracking #1950), behind the incubating
  `hooks` flag, numbered from the hooks branch's block. 2.132: `hooks.trust` (in two steps: without
  `reviewed` it answers the review and trusts nothing; with it, exactly that or `REVISION_STALE`)
  and `hooks.revoke`, under the owner-only `hooks.trust` permission and audited by reference and
  digests, and the error codes `HOOK_UNTRUSTED`, `HOOK_REFUSED` and `HOOK_BLOCKED`. 2.133:
  `hooks.test`, one run of a trusted hook against a fixture or recorded event through the
  delivery's launch checks, runner and containment, its decision reported from a verified end only
  and never applied. 2.134: `hooks.deliveries.list` (`config.read`; a run's deliveries only to a
  caller that may read the run) and `hooks.deliveries.retry` (`hooks.trust`; a failed delivery
  back to pending under its own `deliveryId`). With the flag off none is in `hello.methods` and
  each answers `PROTOCOL_METHOD`; the acts are absent from a `--read-only` daemon.
- **daemon:** With the `hooks` flag on, `orrery serve` answers these methods and sends
  `hooks.changed` when trust is granted or revoked, or a delivery retried, through it. It still
  dispatches no hooks live, and `hooks.test` answers `HOOK_REFUSED` (`event-unavailable`) for a
  recorded event until run context for an envelope is served.
- **store:** The hook journal can reopen a `failed` delivery with an attempt left
  (`hook.delivery.reopened`, a new round under the same delivery id).
