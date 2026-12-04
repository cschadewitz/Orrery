- **engine:** A pool step that cannot be opened on its member, because the member cannot be
  reached, refuses the credential or protocol, or does not have the agent's workflow, goes to
  the pool's next member with room instead (#1237). Nothing has been sent to the member it
  leaves. When no member can take it, the step fails and names each member and why. A retried
  step stays on the member it was sent to.
