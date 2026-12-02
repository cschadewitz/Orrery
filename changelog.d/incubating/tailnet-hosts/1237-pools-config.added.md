- **config:** `pools:` names groups of `remotes`, and a `type: orca-daemon` agent can target one
  with `pool:` instead of `profile:` (#1237). The config checks that every member is a remote,
  listed once, and that an agent names a pool that exists. Steps are not dispatched to a pool
  yet: such a step is refused before anything is sent.
