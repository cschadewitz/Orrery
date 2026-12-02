- **engine:** Project memory has one writer (#1395): a memory service that decides whose run
  this is from the root run's verified actor (never from vars or caller fields), makes a
  person's own entries active at once and anyone else's a proposal, and keeps a user's entries
  placed everywhere in their user-memory home. New `memory.read` and `memory.write` grants are
  in the owner preset only. Nothing constructs the service while the `project-memory` flag is off.
