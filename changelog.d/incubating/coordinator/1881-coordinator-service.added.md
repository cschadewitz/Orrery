- **daemon, agents, engine, core:** The coordinator answers. Behind the incubating `coordinator`
  flag, `coordinator.send` starts a turn on a host session opened for the thread through the
  engine's session factory, with no tools of its own, a deny-all profile, an empty scratch
  directory under the store and a session slot reserved for it outside `limits.maxAgentSessions`.
  Its tools are the shared operator registry's reads, run as the person who sent the message and
  narrowed to runs, artifacts, workflows, plans and agents; each call and result is journaled as
  digests and ids. Output streams as `coordinator.update`. A session idle for
  `coordinator.idleCloseMinutes` closes; the next turn resumes it or primes a fresh one from the
  journal, and a turn cut off by a restart is marked interrupted. `coordinator.stop` ends only the
  caller's own sessions and turns. A read that completes after its turn ended, its session
  closed or its owner's credential was revoked or rotated is withheld from the agent and journaled
  without a result. A new `coordinator:` config
  section (`agent`, `maxLiveSessions`, `idleCloseMinutes`, `approvals`) applies on restart. An
  agent is accepted only on a route that takes its own tools away; none of the routes Orrery
  ships does yet, so each refuses with the reason, and the coordinator runs today only with an
  embedder's in-process agent such as the scripted one in `@orrery/testing`.
