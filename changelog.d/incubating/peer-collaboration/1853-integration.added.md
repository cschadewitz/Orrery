- **engine, daemon, cli, protocol:** Peer collaboration wired end to end behind the
  `peer-collaboration` flag (#1853): one `orrery-peers` server per collaborating step, with its
  tools bound to the generation the open enrolled and receipts settled at the end of the turn;
  `orrery serve` hands the daemon the peers toolset over `/session-rpc`, the stdio shim launcher,
  the operator reads and an operator steer (`peers.steer`, protocol 2.103) through the engine's
  live delivery; a step whose node opted in to steering gets a live delivery; `orrery run` refuses
  a collaborating workflow, which needs the daemon. The delegation bridge's remote end is served as
  `peers.bridge.*` (protocol 2.102): a parent acts on the delegated run's mailbox only through the
  mirrors it registered itself (another principal with control of the run cannot act as them),
  and a restarted parent still threads replies. The five-agent proof also runs
  at level `durable`, over the journal with a restart and a dropped tunnel, and reaches `passed`.
