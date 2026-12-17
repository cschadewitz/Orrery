- **engine:** Project memory has one writer (#1395): a memory service that decides whose run
  this is from the root run's sealed, verified actor and the exact credential behind it (never
  from vars or caller fields), makes the daemon owner's own entries active at once and anyone
  else's a proposal, keeps a user's entries placed everywhere in their user-memory home, places
  repo entries only in the repository `memory.repo` names, and finishes an interrupted forget when
  asked again. New `memory.read` and `memory.write` grants are in the owner preset only. Nothing
  constructs the service while the `project-memory` flag is off.
