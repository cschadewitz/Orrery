- **protocol, daemon:** Protocol 2.83 adds the coordinator's thread methods behind the experimental
  `coordinator` flag: `coordinator.threads.list`, `.get`, `.open` and `.close`, `coordinator.send`,
  `coordinator.cancelTurn`, `coordinator.stop`, and the tool gateway `coordinator.tools.list` and
  `coordinator.tools.call`, with the `coordinator.changed` and `coordinator.update` notifications.
  A new `coordinator.use` permission covers them; the owner preset holds it only while the flag is
  on, and it is stored apart in the credential record so an older release still reads the file. A
  thread belongs to the principal that opened it, and another principal's thread answers as one
  that does not exist. With the flag off none of the methods is listed or answered. This release
  serves them from the thread journal with no agent behind it: threads open, read back and close,
  and a message is recorded, but no turn starts yet.
  `coordinator.threads.get` answers a bounded page (item and byte limits across messages, turns,
  tool calls and actions) with a continuation cursor, `coordinator.threads.list` pages by cursor,
  `coordinator.cancelTurn` cancels only the turn it names, and `coordinator.stop` stops only the
  caller's own sessions, turns and mandates.
