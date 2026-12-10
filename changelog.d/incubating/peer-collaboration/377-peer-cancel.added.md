- **daemon, cli, app:** an operator can cancel a peer message's deliveries not yet received
  (#377, protocol 2.101): `peers.messages.cancel` under `runs.control`, audited and absent on a
  `--read-only` daemon; `orrery peers cancel <messageId> --run <runId>`; and Cancel undelivered
  (Keep, then ✕ Confirm cancel) on a message in the app's Messages tab. Peer refusals are named
  on the wire as `PEER_WIRE_ERROR_CODES`. Off behind the `peer-collaboration` flag.
