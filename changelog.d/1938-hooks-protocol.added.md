- **protocol:** Hooks on the wire (#1938, tracking #1950), behind the incubating `hooks` flag and
  numbered from the hooks branch's reserved block (renumbered above main when it lands). 2.130:
  `hooks.list` and `hooks.get` under `config.read`, answering `HookView`s (reference, id, scope,
  source, events, matcher, handler kind, enabled, trust state and the last delivery by fixed code;
  never a command, address, key or anything a hook wrote), and the store-wide `hooks.changed`
  notification. 2.131: the `hook.ran` event, withheld from clients reading events in 2.130 or
  earlier with their cursors kept; an optional `hooks` on an `agent.permission` rule; and a permission
  ask's `context.hook`. With the flag off the methods are not in `hello.methods` and answer
  `PROTOCOL_METHOD`.
- **daemon:** With the `hooks` flag on, `orrery serve` answers `hooks.list` and `hooks.get` (also when
  `--read-only`) and sends `hooks.changed` for each configuration generation it activates.
- **engine:** The hook dispatcher tells a `ran` listener of each delivery it ends, and
  `hookRanEvent` turns a run's into a `hook.ran` payload; nothing appends it to a run log yet. The
  lifecycle bus carries an `agent.permission` rule's `hooks` into `permission.decided`.
