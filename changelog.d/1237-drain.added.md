- **core, engine, daemon:** A pool member can be drained before it leaves: `pools[].draining`
  lists members (each one of the pool's `remotes`) that take no new step (#1237). A step already
  bound to a draining member, running there or retried by its delegation receipt, still goes
  to it, so it can finish. A step waiting for a slot when its member starts draining goes to
  another member. A member that starts draining after it was picked is checked again once its
  session opens (the step then goes to another member) and right before the run is sent there,
  after a protected task's hello (the step is refused, with nothing sent). When every member is draining, a pool step is
  refused at once, naming the pool. The engine's session-slot view counts the slots held on
  each remote, so a draining member can be seen to be idle.
