- **core:** Peer collaboration has a contract (#1853, ADR 0013): participants with stable
  addresses and generations, a versioned message envelope with eight per-recipient delivery
  states, named limits, typed refusals, the mailbox journal's events, the participant capability
  token for the stdio shim, the five peer tools' arguments and the `PeerService` interface. Nothing
  uses it yet; it is off behind the `peer-collaboration` flag.
