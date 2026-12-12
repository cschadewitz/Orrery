- **testing:** the five-agent proof of peer collaboration (#1856): `runFiveAgents` drives any
  `PeerService` through a question, two answers and a report to all across five agents (two
  visits of one agent, a checkpoint-only agent replaced by a shim session, an SSH-host agent and a
  delegated one), with seeded faults (replay, killed sender and recipient, revocation, expiry,
  cancel during delivery, a full mailbox, steering) and writes JSON evidence. Every case is
  required and has a result; a run that skipped one (a durable restart, the dropped tunnel) is
  `incomplete`, never `passed`, and the evidence is marked `synthetic`: it drives the service
  directly and is not a native five-agent qualification. The two-daemon workflow also runs on pull
  requests into `feature/**`; it does not run this fixture.
