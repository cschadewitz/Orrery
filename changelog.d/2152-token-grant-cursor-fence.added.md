- **daemon, integrations, cli:** Feedback triggers (#2152): `orrery triggers enroll` issues the
  trigger principal with its token grant for exactly the binding's source and publish secrets, as
  the secret catalog pins them, and refuses a secret that is not pinned for its role before anything
  is stored; a credential whose grant names any other use is not the trigger's. The batcher's
  journal cursor moves only through the intake poller, under its lease tenure and journal fence.
  The acceptance tests now run both production checks instead of their stand-ins.
