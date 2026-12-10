- **testing:** the five-agent proof of peer collaboration (#1856): `runFiveAgents` drives any
  `PeerService` through a question, two answers and a report to all across five agents (two
  visits of one agent, a checkpoint-only agent replaced by a shim session, an SSH-host agent and a
  delegated one), with seeded faults (replay, killed sender and recipient, revocation, expiry,
  cancel during delivery, a full mailbox, steering) and writes JSON evidence. The two-daemon
  workflow also runs on pull requests into `feature/**`.
