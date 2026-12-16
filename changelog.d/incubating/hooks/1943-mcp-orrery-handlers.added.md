- **core, engine, daemon:** Hooks have `mcp` and `orrery` handlers (#1943, tracking #1950), behind
  the incubating `hooks` flag and constructed by nothing in `orrery serve` yet. An `mcp` hook calls
  one tool on a server of the `capabilities` catalog; an `orrery` hook calls one tool of the shared
  operator registry: a read tool, or `cancel_run` on the run that triggered it and no other (`pause`
  once the registry has it). Any other run or mutate tool, a run tool on an event without a run, a
  server missing from the catalog and a `runId` that is not the triggering run are refused when the
  configuration is validated. A tool's arguments are a fixed template of literals and whole
  envelope fields (ids, names, numbers and times); nothing is interpolated. Calls are made as the
  principal that trusted the hook: an `mcp` hook can be trusted only by a principal granted its
  server, and the grant is asked again at every call. Trust is re-checked synchronously as the last
  thing before each call, so a revoked or changed grant calls nothing. An `orrery` hook's call goes
  through the guard and is audited with the trusting principal as actor and `via: { hook, delivery }`;
  the guard itself re-checks the hook's trust and the principal's credential as its last step, after
  its resource and ownership awaits and immediately before the operation's handler
  (`RequestMeta.beforeHandle`), so a grant or credential that changed meanwhile calls nothing.
  At a gate a tool hook's answer is never a decision: success is no objection, anything else is
  the gate's failure decision, so these hooks only tighten. `mcp` observe deliveries go through an
  effect outbox; nothing a tool answers is recorded.
- **protocol:** 2.135 adds the `hook` variant of `via` on run events' verified actor and on
  `startedBy` and `cancelledBy`, withheld from a reader before 2.135 (`actorForReader`), and the
  `mcp` and `orrery` handler kinds on `HookView` and `hook.ran`.
