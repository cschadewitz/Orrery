- **app:** Each agent card on the Agents screen has a **Test connection** button. It asks the
  daemon to start the agent, complete the handshake and close it, without starting a run, so a
  newly configured agent can be told from a broken one: the card turns to ok with its handshake
  time, or shows why it failed (with "Command not found" when that is the reason). An agent that
  uses secret references is not started by a test, and the card says so instead of failing.
