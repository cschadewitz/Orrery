- **core:** Hooks have a contract (#1931, tracking #1950): the incubating `hooks` flag, the design
  in `docs/hooks.md`, and schemas for the event catalogue (with names reserved for peer,
  coordinator, intake and effect events), matchers (exact strings, lists and `*` globs; no
  regular expressions), hook definitions, per-event decisions (none of which is `allow`), version 1
  of the lifecycle event and of the envelope a hook receives, and `strictest()`, which combines
  decisions at a gate. An envelope names its payload mode (`payloadMode: summary | full`), and a
  summary envelope cannot carry content text or an absolute path. An envelope need not carry
  `artifact.recorded`'s store digest, which stays on the lifecycle event. A delivery-ready check
  (`checkDeliverableHookEnvelope`) refuses an envelope that is not redacted or is over its byte
  bound, measured on its exact canonical JSON bytes. Nothing reads them yet, and turning the flag
  on changes nothing.
