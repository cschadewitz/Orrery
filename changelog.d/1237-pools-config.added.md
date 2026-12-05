- **config:** `pools:` names groups of `remotes`, and a `type: orrery-daemon` agent can target one
  with `pool:` instead of `profile:` (#1237). Each step goes to a member with a free slot under
  that daemon's own session cap, the least used first, and waits with a message naming the
  pool when every member is full. A retried step goes back to the member it was sent to, never
  to another one. The config checks that every member is a remote listed once, that an agent
  names a pool that exists, and that a pool agent opens a session per step.
